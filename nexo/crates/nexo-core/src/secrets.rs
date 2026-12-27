//! Keys, tokens and passwords in what a tool prints: [`hide`] puts a mask in their place before the text enters the
//! conversation, and [`reveal`] puts the values back in the arguments of a call when it runs. The model works with the
//! mask (`[hidden:github-…]`, eight hex digits at the end), so neither the provider nor the saved session gets the value.
//!
//! Unlike [`crate::redact`], which is greedy and one way, this one is strict: hiding a commit id would break the
//! model's work, so a value needs a known key format, or a name that says what it is and a random look. A value with
//! neither goes through: this lowers how often a key leaves, it does not promise that none does.
//!
//! The values live in this process only. A mask is made from the value and a random salt of this computer, so the same
//! value gets the same mask in every session and by every sub-agent. After a restart the masks of a resumed session
//! have no value until its source is read again; until then a call that carries one is refused, never run with the mask.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock};

use regex::Regex;
use serde_json::Value;

use crate::tool::{ToolDisplay, ToolOutput};

#[cfg(test)]
mod tests;

/// Told to the model after a result that holds masks.
pub const NOTE: &str = concat!(
    "[nexo: each [hidden:…] above stands for a key or password (`[tools] hide_secrets`). To keep it in the file it is in, ",
    "write its mask as it is: nexo puts the real value there. Anywhere else (a command, another file, a page, a server) ",
    "the person is asked first, so leave it out of messages, commits and logs. To see it, the person types `!` and the mask.]"
);

/// `[tools] hide_secrets`. Process wide: a configuration that is loaded can turn it on, and none turns it off.
static ON: AtomicBool = AtomicBool::new(false);
static STORE: LazyLock<Store> = LazyLock::new(Store::default);

tokio::task_local! {
    /// The values behind the masks of the call this task runs.
    static CALL: Carried;
}

/// Runs a call with `carried` known to every [`hide`] inside it: where the tool shortens its output, and in the jobs
/// it starts.
pub async fn within<F: std::future::Future>(carried: Carried, call: F) -> F::Output {
    CALL.scope(carried, call).await
}

/// Turns the hiding on or off for this process (`[tools] hide_secrets`).
pub fn set_on(on: bool) {
    ON.store(on, Ordering::Relaxed);
}

pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// How many bytes at the end of `text`, which was cut there, are a word that goes whole: half a key would not be known
/// for one. 0 with the hiding off.
pub fn split_word(text: &[u8]) -> usize {
    if !on() {
        return 0;
    }
    let word = text.iter().rev().take_while(|b| b.is_ascii_alphanumeric() || b"_-+/=.".contains(b)).count();
    if word <= 512 {
        word
    } else {
        0
    }
}

/// Hiding on, with a salt that touches no file: for the tests of every crate.
#[doc(hidden)]
pub fn on_for_tests() {
    let _ = STORE.salt.set("a fixed salt for the tests".into());
    set_on(true);
}

/// `text` with every key and password masked. Borrowed when there was none. Running it twice changes nothing.
pub fn hide(text: &str) -> Cow<'_, str> {
    if !on() {
        return Cow::Borrowed(text);
    }
    CALL.try_with(|c| c.hide(text)).unwrap_or_else(|_| STORE.hide_with(text, &Carried::default()))
}

/// Reads the private keys of a whole file, so that a part of it that shows neither their first nor their last line
/// is masked too.
pub fn learn(text: &str) {
    if text.contains("PRIVATE KEY-----") {
        hide(text);
    }
}

/// Whether `text` holds a mask this process can turn into its value.
pub fn has_mask(text: &str) -> bool {
    on() && !STORE.carried(text).is_empty()
}

/// What each hidden value in the call `args` is (`password`, `github`…), each once; empty for a call with none.
pub fn kinds(args: &Value) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for (_, mask) in Carried::of(args).values {
        let kind = mask["[hidden:".len()..].rsplit_once('-').map_or("key", |(k, _)| k).to_string();
        if !all.contains(&kind) {
            all.push(kind);
        }
    }
    all
}

/// Whether `tool` runs with the values its masks stand for: those that act on files, commands, pages or a `server`
/// (MCP). For the others (a note, a task, a message) the mask stays what it is.
pub fn acts(tool: &str, server: bool) -> bool {
    const ACT: &[&str] = &[
        "bash",
        "write",
        "edit",
        "read",
        "grep",
        "glob",
        "ls",
        "web_fetch",
        "browser",
        "debug",
        "bin",
        "api",
        "diagnostics",
    ];
    server || ACT.contains(&tool)
}

/// Whether an `edit` or a `write` only puts hidden values back in files that hold them already: nothing new learns them.
pub fn stays_in_file(tool: &str, args: &Value, cwd: &Path) -> bool {
    let one = |v: &Value| {
        let Some(fields) = v.as_object() else { return false };
        let mut values = Vec::new();
        for (k, v) in fields {
            match k.as_str() {
                "content" | "old_string" | "new_string" | "edits" => values.extend(Carried::of(v).values),
                "files" => {}
                // a `check` is a command, and a path cannot carry one
                _ if !Carried::of(v).values.is_empty() => return false,
                _ => {}
            }
        }
        let path = v.get("path").or(v.get("file_path")).and_then(Value::as_str);
        values.is_empty()
            || path
                .and_then(|p| std::fs::read_to_string(cwd.join(p)).ok())
                .is_some_and(|text| values.iter().all(|(value, _)| text.contains(value.as_str())))
    };
    matches!(tool, "edit" | "write")
        && one(args)
        && args.get("files").and_then(Value::as_array).is_none_or(|files| files.iter().all(one))
}

/// What the person typed after `!`, which no model sees.
#[derive(Debug, PartialEq)]
pub enum Typed {
    /// A mask and nothing else: its value, to be shown.
    Show(String),
    /// A command, with its masks as values.
    Run(String),
    /// Why it cannot run.
    No(String),
}

pub fn typed(command: &str) -> Typed {
    if !on() {
        return Typed::Run(command.into());
    }
    STORE.typed(command)
}

/// Whether `mask` touches a letter or a digit in `text`, as in `mysql -pMASK`: what the call prints may then hold the
/// value inside a word.
fn touches_a_letter(text: &str, mask: &str) -> bool {
    let letter = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    text.match_indices(mask)
        .any(|(i, m)| letter(text[..i].chars().next_back()) || letter(text[i + m.len()..].chars().next()))
}

/// The values behind the masks of one call. A short one (a password of eight letters) is hidden in what that call
/// prints and nowhere else: through a whole session it would hide ordinary words, names and code.
#[derive(Clone, Default)]
pub struct Carried {
    values: Vec<(String, String)>,
    /// Finds, in capital or small letters and also inside a word, the values in the pattern of a search, which finds them
    /// there, and those that touch a letter in the call.
    searched: Option<Regex>,
    /// The same values as a regular expression writes them (`a\-b`) where that differs, and their masks.
    escaped: Vec<(String, String)>,
}

impl Carried {
    pub fn of(args: &Value) -> Carried {
        let mut all = Carried::default();
        if on() {
            let mut anywhere = STORE.carried(args.get("pattern").and_then(Value::as_str).unwrap_or_default());
            each_string(args, &mut |s| {
                let here = STORE.carried(s);
                anywhere.extend(here.iter().filter(|(_, mask)| touches_a_letter(s, mask)).cloned());
                all.values.extend(here);
            });
            all.search(anywhere);
        }
        all
    }

    /// `pattern`: the values to find anywhere, and their masks.
    fn search(&mut self, mut pattern: Vec<(String, String)>) {
        if pattern.is_empty() {
            return;
        }
        // of two that start alike the longer one is tried first
        pattern.sort_by_key(|(v, _)| std::cmp::Reverse(v.len()));
        let written: Vec<String> = pattern.iter().map(|(v, _)| regex::escape(v)).collect();
        let any = regex::RegexBuilder::new(&written.join("|")).case_insensitive(true).size_limit(256 << 20).build();
        self.searched = any.ok();
        let pairs = written.into_iter().zip(pattern);
        self.escaped = pairs.filter(|(w, (v, _))| w != v).map(|(w, (_, mask))| (w, mask)).collect();
    }

    /// Those of the call this task runs; none outside one.
    pub fn now() -> Carried {
        CALL.try_with(Carried::clone).unwrap_or_default()
    }

    pub fn hide<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if !on() {
            return Cow::Borrowed(text);
        }
        STORE.hide_with(text, self)
    }

    fn put(&self, s: &mut String) {
        if let Cow::Owned(new) = self.hide(s) {
            *s = new;
        }
    }

    /// Masks what a tool answered, for the model and for the screen. What the person typed into a question of the
    /// agent is theirs and stays.
    pub fn hide_output(&self, tool: &str, out: &mut ToolOutput) {
        if !matches!(tool, "ask_user" | "exit_plan") {
            self.put(&mut out.content);
            self.hide_display(&mut out.display);
        }
    }

    pub fn hide_display(&self, display: &mut ToolDisplay) {
        match display {
            ToolDisplay::Diff { old, new, .. } => {
                self.put(old);
                self.put(new);
            }
            ToolDisplay::File { text, .. } => self.put(text),
            ToolDisplay::Shell { command, stdout, stderr, .. } => {
                self.put(command);
                self.put(stdout);
                self.put(stderr);
            }
            ToolDisplay::List { items } => items.iter_mut().for_each(|s| self.put(s)),
            _ => {}
        }
    }
}

/// Masks an output that comes line by line: a private key is known by its first line only.
#[derive(Default)]
pub struct Lines {
    carried: Carried,
    /// How many more lines may belong to the private key that began.
    key: usize,
    /// The line before was a whole one of it: the last, short one may follow.
    whole: bool,
}

impl Lines {
    pub fn new(carried: Carried) -> Lines {
        Lines { carried, key: 0, whole: false }
    }

    pub fn hide(&mut self, line: &str) -> String {
        if !on() {
            return line.to_string();
        }
        if line.contains("PRIVATE KEY-----") {
            self.key = if line.contains("-----BEGIN ") { 200 } else { 0 };
            self.whole = false;
        } else if self.key > 0 {
            self.key -= 1;
            let body = line.trim();
            let part = !body.is_empty() && body.bytes().all(in_key);
            let ours = part && (body.len() >= 40 || (self.whole && body.len() >= 4));
            self.whole = part && body.len() >= 40;
            if ours {
                return line.replace(body, &STORE.mask(&mut STORE.known(), body, "private-key"));
            }
        }
        self.carried.hide(line).into_owned()
    }
}

/// The arguments a call runs with: each mask in them is its value again (see [`acts`]). `[hidden::…]`, with one colon
/// more, is that text itself and loses the colon. Err says why the call must not run.
pub fn reveal<'a>(tool: &str, server: bool, args: &'a Value) -> Result<Cow<'a, Value>, String> {
    if !on() || !acts(tool, server) {
        return Ok(Cow::Borrowed(args));
    }
    STORE.reveal_as(args, server, tool == "grep")
}

/// The salt of the masks: made once, readable by the user alone. Without it a mask could be guessed back from a list
/// of common passwords. Where it cannot be saved the masks last for this process.
fn salt() -> String {
    use std::io::Write;
    let path = crate::paths::data_dir().join("keys").join("mask-salt");
    let read = || std::fs::read_to_string(&path).ok().filter(|s| s.len() >= 32);
    if let Some(s) = read() {
        return s;
    }
    let new = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
    let save = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            crate::fsmode::create_private_dir(dir)?;
        }
        crate::fsmode::private_file().write(true).create_new(true).open(&path)?.write_all(new.as_bytes())
    };
    match save() {
        Ok(()) => new,
        // another nexo made it at the same moment
        Err(_) => read().unwrap_or(new),
    }
}

#[derive(Default)]
struct Known {
    masks: HashMap<String, String>,
    values: HashMap<String, String>,
    /// Finds every value of [`ANYWHERE`] characters or more.
    finder: Arc<Finder>,
}

/// Most values are in one expression, the newest apart: an output with a new key on every line does not build it anew
/// for each.
#[derive(Clone, Default)]
struct Finder {
    built: Option<Regex>,
    count: usize,
    fresh: Vec<String>,
}

#[derive(Default)]
struct Store {
    /// Read or made with the first mask: a session that shows no key leaves no file.
    salt: OnceLock<String>,
    known: Mutex<Known>,
}

/// Where a value is put back.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Text,
    /// A command line, where a value with a quote or a `;` in it would run as code.
    Shell,
    /// A search pattern: the value is looked for as it is.
    Pattern,
}

/// A value this long is masked wherever it shows again, also with no name beside it: no word is that long by chance.
const ANYWHERE: usize = 16;

impl Store {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `carried`: the values of the call that printed `text`, looked for besides the long ones: as whole words, and
    /// some of them anywhere (`Carried::searched`).
    fn hide_with<'a>(&self, text: &'a str, carried: &Carried) -> Cow<'a, str> {
        // each with its mask where that is not the one of the text itself
        let mut spans: Vec<_> = find(text).into_iter().map(|(at, kind)| (at, kind, None)).collect();
        // searched without the lock: calls that run together do not wait for each other's output
        let finder = self.known().finder.clone();
        if let Some(built) = &finder.built {
            spans.extend(built.find_iter(text).map(|m| (m.range(), "key", None)));
        }
        for value in &finder.fresh {
            spans.extend(text.match_indices(value.as_str()).map(|(i, v)| (i..i + v.len(), "key", None)));
        }
        if let Some(searched) = &carried.searched {
            spans.extend(searched.find_iter(text).map(|m| (m.range(), "key", None)));
        }
        for (value, mask) in &carried.escaped {
            spans.extend(text.match_indices(value.as_str()).map(|(i, v)| (i..i + v.len(), "key", Some(mask))));
        }
        let edge = |c: Option<char>| !c.is_some_and(char::is_alphanumeric);
        for (value, _) in &carried.values {
            let whole = text
                .match_indices(value.as_str())
                .filter(|(i, v)| edge(text[..*i].chars().next_back()) && edge(text[i + v.len()..].chars().next()));
            spans.extend(whole.map(|(i, v)| (i..i + v.len(), "key", None)));
        }
        if spans.is_empty() {
            return Cow::Borrowed(text);
        }
        // the longest of those that start together; one that begins inside another is hidden with it, to the end of both
        spans.sort_by_key(|(at, ..)| (at.start, std::cmp::Reverse(at.end)));
        spans.dedup_by(|next, last| {
            let inside = next.0.start < last.0.end;
            if inside && next.0.end > last.0.end {
                last.0.end = next.0.end;
                last.2 = None;
            }
            inside
        });
        let mut known = self.known();
        let mut out = String::with_capacity(text.len());
        let mut done = 0;
        for (at, kind, own) in spans {
            out.push_str(&text[done..at.start]);
            match own {
                Some(mask) => out.push_str(mask),
                None => out.push_str(&self.mask(&mut known, &text[at.clone()], kind)),
            }
            done = at.end;
        }
        out.push_str(&text[done..]);
        Cow::Owned(out)
    }

    fn find_anywhere(known: &mut Known, value: &str) {
        let mut finder = Finder::clone(&known.finder);
        finder.fresh.push(value.to_string());
        if finder.fresh.len() > 32 + finder.count / 4 {
            let mut long: Vec<&str> = known.masks.keys().map(String::as_str).filter(|v| v.len() >= ANYWHERE).collect();
            // of two that start alike the longer one is tried first
            long.sort_by_key(|v| std::cmp::Reverse(v.len()));
            let count = long.len();
            let all: Vec<String> = long.into_iter().map(regex::escape).collect();
            if let Ok(built) = regex::RegexBuilder::new(&all.join("|")).size_limit(256 << 20).build() {
                finder = Finder { built: Some(built), count, fresh: Vec::new() };
            }
        }
        known.finder = Arc::new(finder);
    }

    fn typed(&self, command: &str) -> Typed {
        let gone = |mask: &str| {
            format!("nexo holds no value for {mask}: values are kept only until it closes. Read its source again.")
        };
        let alone = MASK.find(command).filter(|m| m.as_str() == command.trim());
        if let Some(m) = alone {
            return match self.carried(m.as_str()).pop() {
                Some((value, _)) => Typed::Show(value),
                None => Typed::No(gone(m.as_str())),
            };
        }
        match self.reveal_text(command, Place::Shell) {
            Ok(c) => Typed::Run(c.into_owned()),
            // a mask nobody made is only text here: the person wrote it
            Err(_) if self.carried(command).is_empty() => Typed::Run(command.into()),
            Err(why) => Typed::No(why),
        }
    }

    /// The masks of `text` this process has the values of.
    fn carried(&self, text: &str) -> Vec<(String, String)> {
        if !text.contains("[hidden:") {
            return Vec::new();
        }
        let known = self.known();
        MASK.captures_iter(text)
            .filter(|c| c[1].len() == 1)
            .filter_map(|c| Some((known.values.get(&c[2])?.clone(), c[0].to_string())))
            .collect()
    }

    fn mask(&self, known: &mut Known, value: &str, kind: &str) -> String {
        if let Some(m) = known.masks.get(value) {
            return m.clone();
        }
        let digest = crate::hash::sha256_hex(format!("{}{value}", self.salt.get_or_init(salt)).as_bytes());
        // two values with the same eight digits are told apart by sixteen
        let id = if known.values.contains_key(&digest[..8]) { &digest[..16] } else { &digest[..8] };
        let mask = format!("[hidden:{kind}-{id}]");
        known.values.insert(id.to_string(), value.to_string());
        known.masks.insert(value.to_string(), mask.clone());
        if value.len() >= ANYWHERE {
            Store::find_anywhere(known, value);
        }
        mask
    }

    fn reveal_as<'a>(&self, args: &'a Value, server: bool, regex: bool) -> Result<Cow<'a, Value>, String> {
        let mut any = false;
        each_string(args, &mut |s| any |= MASK.is_match(s));
        if !any {
            return Ok(Cow::Borrowed(args));
        }
        let mut new = args.clone();
        // the pattern of a search is done apart: there a value is looked for as it is
        let pattern = new.get_mut("pattern").filter(|_| regex).map(Value::take);
        self.reveal_in(&mut new, server, Place::Text)?;
        if let Some(mut p) = pattern {
            self.reveal_in(&mut p, server, Place::Pattern)?;
            new["pattern"] = p;
        }
        Ok(Cow::Owned(new))
    }

    fn reveal_in(&self, v: &mut Value, server: bool, place: Place) -> Result<(), String> {
        match v {
            Value::String(s) => {
                if let Cow::Owned(new) = self.reveal_text(s, place)? {
                    *s = new;
                }
                Ok(())
            }
            Value::Array(a) => a.iter_mut().try_for_each(|v| self.reveal_in(v, server, place)),
            Value::Object(o) => o.iter_mut().try_for_each(|(k, v)| {
                // the permission rules and the file claims judge a path as the model wrote it: it never changes here
                if !server && matches!(k.as_str(), "path" | "paths" | "file_path") {
                    let mut mask = None;
                    each_string(v, &mut |s| {
                        mask = mask.take().or_else(|| MASK.find(s).map(|m| m.as_str().to_string()))
                    });
                    return match mask {
                        None => Ok(()),
                        Some(mask) => Err(format!(
                            "The call did not run: {mask} hides a part of a file name, and `{k}` cannot carry it. Use \
                             `bash` with the mask in the command: there it becomes the real name."
                        )),
                    };
                }
                let shell = matches!(k.as_str(), "command" | "cmd" | "check" | "wait_until");
                self.reveal_in(v, server, if shell { Place::Shell } else { place })
            }),
            _ => Ok(()),
        }
    }

    fn reveal_text<'a>(&self, s: &'a str, place: Place) -> Result<Cow<'a, str>, String> {
        let known = self.known();
        let mut out = String::new();
        let mut done = 0;
        for c in MASK.captures_iter(s) {
            let all = c.get(0).expect("the match");
            let mask = all.as_str();
            out.push_str(&s[done..all.start()]);
            done = all.end();
            // written with one colon more: the text itself is meant
            if c[1].len() > 1 {
                out.push_str(&mask.replacen(':', "", 1));
                continue;
            }
            let Some(value) = known.values.get(&c[2]) else {
                return Err(format!(
                    "The call did not run: nexo holds no value for {mask} (values are kept in memory only). If it stands \
                     for a key, read the file or run the command that showed it again, then repeat this call. If this \
                     text itself is meant, as in a test or a document, write it with two colons: {}",
                    mask.replacen(':', "::", 1)
                ));
            };
            let plain = |c: char| c.is_ascii_alphanumeric() || "_./+=:@%~,-".contains(c);
            if place == Place::Shell && !value.chars().all(plain) {
                return Err(format!(
                    "The call did not run: the value of {mask} holds characters a shell reads as code. Let the command \
                     read the value itself, from the file or the variable that holds it."
                ));
            }
            match place {
                Place::Pattern => out.push_str(&regex::escape(value)),
                _ => out.push_str(value),
            }
        }
        if done == 0 {
            return Ok(Cow::Borrowed(s));
        }
        out.push_str(&s[done..]);
        Ok(Cow::Owned(out))
    }
}

fn each_string(v: &Value, f: &mut dyn FnMut(&str)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter().for_each(|v| each_string(v, f)),
        Value::Object(o) => o.values().for_each(|v| each_string(v, f)),
        _ => {}
    }
}

// ------------------------------------------------------------ what looks like a key

fn re(p: &str) -> Regex {
    Regex::new(p).expect("a fixed pattern")
}

static MASK: LazyLock<Regex> = LazyLock::new(|| re(r"\[hidden(:+)[a-z-]+-([0-9a-f]{16}|[0-9a-f]{8})\]"));

/// The key formats of the services. The hex escapes keep the pattern text itself from reading as a key.
static FORMATS: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?-u:\b)(?:\x73k-[A-Za-z0-9_-]{20,}|gh[pousr]_[A-Za-z0-9]{36,}|github_pat_[A-Za-z0-9_]{40,}|",
        r"glpat-[A-Za-z0-9_-]{20,}|xox[abeprs]-[A-Za-z0-9-]{20,}|(?:AKIA|ASIA)[0-9A-Z]{16}(?-u:\b)|",
        r"AIza[0-9A-Za-z_-]{35}|GOCSPX-[A-Za-z0-9_-]{20,}|ya29\.[A-Za-z0-9_-]{20,}|gsk_[0-9A-Za-z]{40,}|",
        r"hf_[A-Za-z0-9]{30,}|npm_[A-Za-z0-9]{36}|xai-[A-Za-z0-9]{40,}|[\x73r]k_(?:live|test)_[A-Za-z0-9]{16,}|",
        r"whsec_[A-Za-z0-9+/]{24,}|csk-[A-Za-z0-9]{20,}|tvly-[A-Za-z0-9-]{20,}|pplx-[A-Za-z0-9]{40,}|",
        r"pypi-[A-Za-z0-9_-]{50,}|dckr_pat_[A-Za-z0-9_-]{20,}|SG\.[A-Za-z0-9_-]{20,}\.[A-Za-z0-9_-]{30,}|",
        r"eyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{16,})"
    ))
});

/// The first letters of a format, and what its mask calls it; anything else is a `key`.
const KINDS: &[(&str, &str)] = &[
    ("gh", "github"),
    ("github", "github"),
    ("glpat", "gitlab"),
    ("xox", "slack"),
    ("AKIA", "aws"),
    ("ASIA", "aws"),
    ("AIza", "google"),
    ("GOCSPX", "google"),
    ("ya29", "google"),
    ("whsec", "stripe"),
    ("eyJ", "jwt"),
];

static BEARER: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"(?i-u:\b(?:bearer|basic|authorization["']?[ \t]{0,20}[:=][ \t]{0,20}["']?token)[ \t]{1,20})"#)
});

/// A word that may name a secret, the rest of the name, and what stands between it and the value. The whole name is
/// judged by [`names_secret`].
static NAMED: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i-u:(?:pass|pwd|secret|token|key)([a-z0-9_.-]{0,40}))",
        r#"(?:(?:\\?["'])?[ \t]{0,20}(?:=>|:=|[:=])[ \t]{0,20}|>|[ \t]{1,4})"#
    ))
});

/// `machine HOST login USER password VALUE`, on one line or several, also with the line numbers of `read`.
static NETRC: LazyLock<Regex> = LazyLock::new(|| {
    let gap = r"(?:\s|[0-9]+│)+";
    re(&format!(r"\bmachine[ \t]+\S+{gap}login[ \t]+\S+{gap}password[ \t]+(\S+)"))
});

/// A last word that tells something about the secret, not the secret: `token_count`, `secret_name`.
const ABOUT: &[&str] = &[
    "id",
    "ids",
    "hash",
    "digest",
    "name",
    "names",
    "type",
    "kind",
    "count",
    "limit",
    "file",
    "path",
    "dir",
    "url",
    "uri",
    "ttl",
    "expiry",
    "expires",
    "expiration",
    "len",
    "length",
    "size",
    "endpoint",
    "header",
    "prefix",
    "suffix",
    "regex",
    "pattern",
    "env",
    "var",
    "usage",
    "budget",
    "version",
    "field",
    "at",
    "time",
    "index",
    "status",
    "format",
    "in",
    "cmd",
];

/// What makes a `token` no secret when it stands before it.
const NOT_TOKEN: &[&str] = &["page", "next", "cursor", "continuation", "cancel", "public"];

/// The same for a `key`: names of data and of places.
const NOT_KEY: &[&str] = &[
    "public",
    "pub",
    "site",
    "primary",
    "foreign",
    "sort",
    "partition",
    "cache",
    "object",
    "index",
    "row",
    "hash",
    "dict",
    "map",
    "lookup",
    "unique",
    "composite",
    "idempotency",
    "json",
    "host",
    "registry",
    "config",
    "s3",
    "group",
    "routing",
    "event",
    "react",
    "item",
    "the",
    "a",
    "each",
    "dedup",
    "sha",
    "commit",
    "node",
    "project",
    "translation",
];

/// The words of a name, in small letters: `API_KEY_IOS`, `accountKey` and `api-key` alike.
fn words(name: &str) -> Vec<String> {
    let c: Vec<char> = name.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut open = false;
    for i in 0..c.len() {
        if !c[i].is_ascii_alphanumeric() {
            open = false;
            continue;
        }
        let up = c[i].is_ascii_uppercase();
        let after_small = i > 0 && !c[i - 1].is_ascii_uppercase();
        let before_small = c.get(i + 1).is_some_and(char::is_ascii_lowercase);
        if !open || (up && (after_small || before_small)) {
            out.push(String::new());
            open = true;
        }
        out.last_mut().expect("just pushed").push(c[i].to_ascii_lowercase());
    }
    out
}

/// What the name `name` says its value is: None when it is no secret.
fn names_secret(name: &str) -> Option<&'static str> {
    let w = words(name);
    let kind = |i: usize| -> Option<&'static str> {
        let (word, before) = (w[i].as_str(), i.checked_sub(1).map(|b| w[b].as_str()));
        let ends = |all: &[&str]| all.iter().any(|e| word.ends_with(e));
        if matches!(word, "pass" | "pwd") || ends(&["password", "passwd", "passphrase"]) {
            return Some("password");
        }
        if ends(&["secret"]) {
            return Some("secret");
        }
        if ends(&["token"]) {
            return (!before.is_some_and(|b| NOT_TOKEN.contains(&b))).then_some("token");
        }
        let whole = ends(&["apikey", "accesskey", "secretkey", "privatekey", "authkey", "accountkey"]);
        (whole || (word == "key" && before.is_some_and(|b| !NOT_KEY.contains(&b)))).then_some("key")
    };
    let (at, kind) = (0..w.len()).rev().find_map(|i| kind(i).map(|k| (i, k)))?;
    if kind != "password" && kind != "secret" && is_public(name) {
        return None;
    }
    let last = w.last().filter(|_| at + 1 < w.len());
    (!last.is_some_and(|l| ABOUT.contains(&l.as_str()) || l.starts_with("sha"))).then_some(kind)
}

/// Whether a name says that its value is made to be seen: `NEXT_PUBLIC_MAP_TOKEN`, `PUBLISHABLE_KEY`, `anonKey`. Not
/// when it also says the opposite (`PUBLIC_API_SECRET_KEY`), and only its last part counts: in `public.users.api_key`
/// the first one is the schema of a database.
fn is_public(name: &str) -> bool {
    if words(name).iter().any(|x| x.contains("secret") || x.contains("private") || x == "service") {
        return false;
    }
    let w = words(name.trim_end_matches('.').rsplit('.').next().unwrap_or(name));
    w.iter().any(|x| matches!(x.as_str(), "public" | "publishable"))
        || w.windows(2).any(|p| p[0] == "anon" && p[1] == "key")
}

/// The same for the name written before the value that starts at `at`.
fn named_public(text: &str, at: usize) -> bool {
    let head = text[..at].trim_end_matches(['"', '\'', '`', '\\', '>', ' ', '\t']);
    let Some(head) = head.strip_suffix(['=', ':']) else { return false };
    let head = head.trim_end_matches(['"', '\'', '\\', ':', ' ', '\t']);
    let name = head.bytes().rev().take(64).take_while(|b| b.is_ascii_alphanumeric() || b"_.-".contains(b)).count();
    is_public(&head[head.len() - name..])
}

/// Placeholders, samples and templates.
static MADE_UP: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i-u:your|example|change[ ._-]?me|x{4}|placeholder|dummy|fake|redacted|hidden|\.\.\.|\*{3}|[<>{}`]|",
        r"^\$|abcdef|123456|test|sample|foobar)|…"
    ))
});

static UUID: LazyLock<Regex> = LazyLock::new(|| re(r"^(?i-u:[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12})$"));

fn made_up(v: &str) -> bool {
    let mut run = 0;
    let mut last = 0;
    let repeats = v.bytes().any(|b| {
        run = if b == last { run + 1 } else { 1 };
        last = b;
        run >= 6
    });
    repeats || MADE_UP.is_match(v)
}

/// Whether `v` looks drawn at random: hex digits, or letters, digits and signs that change between one another often.
/// Words, names of code and versions change far less.
fn random(v: &str) -> bool {
    let b: Vec<u8> = v.bytes().filter(|b| b.is_ascii_alphanumeric() || b"!@#$%^&*()".contains(b)).collect();
    let has = |f: fn(&u8) -> bool| b.iter().any(f);
    let (small, capital, digit) = (has(u8::is_ascii_lowercase), has(u8::is_ascii_uppercase), has(u8::is_ascii_digit));
    if b.len() < 16 || !(small || capital) {
        return false;
    }
    let mixed = small && capital;
    if digit && !mixed && b.iter().all(u8::is_ascii_hexdigit) {
        return true;
    }
    // the least share of steps, in percent, from one kind of character to another
    let share = match (mixed, digit) {
        (true, true) => 40,
        // only letters: a name such as `getUserToken` changes in a third of its steps
        (true, false) => 45,
        (false, true) if v.contains(['-', '_', '.', '/', ':']) => 30,
        (false, true) => 20,
        (false, false) => return false,
    };
    changes(&b) * 100 >= share * (b.len() - 1)
}

fn changes(b: &[u8]) -> usize {
    let class = |b: u8| (b.is_ascii_lowercase(), b.is_ascii_uppercase());
    b.windows(2).filter(|w| class(w[0]) != class(w[1])).count()
}

/// The same for a value with the head of a service's keys: the head has said nearly all.
fn random_after_head(v: &str) -> bool {
    let b: Vec<u8> = v.bytes().filter(u8::is_ascii_alphanumeric).collect();
    let mixed = b.iter().any(u8::is_ascii_lowercase) && b.iter().any(u8::is_ascii_uppercase);
    random(v) || (b.len() >= 16 && mixed && changes(&b) * 4 >= b.len() - 1)
}

type Found = (Range<usize>, &'static str);

/// Where the keys and passwords of `text` are, and what each is called. They may overlap.
fn find(text: &str) -> Vec<Found> {
    let mut out = Vec::new();
    formats(text, &mut out);
    private_keys(text, &mut out);
    addresses(text, &mut out);
    named(text, &mut out);
    out
}

fn formats(text: &str, out: &mut Vec<Found>) {
    for m in FORMATS.find_iter(text) {
        let v = m.as_str();
        let kind = KINDS.iter().find(|(p, _)| v.starts_with(p)).map_or("key", |(_, k)| *k);
        // the head of the format is no part of what is judged (`sk_test_…` is a key)
        let head = v.bytes().take(12).rposition(|b| b == b'_' || b == b'-').map_or(0, |i| i + 1);
        // these two formats serve public keys as well as secret ones; the others are always a secret
        if (v.starts_with("AIza") || v.starts_with("eyJ")) && named_public(text, m.start()) {
            continue;
        }
        let sure = matches!(kind, "aws" | "jwt");
        if !made_up(&v[head..]) && (sure || random_after_head(&v[head..])) {
            out.push((m.range(), kind));
        }
    }
    for m in BEARER.find_iter(text) {
        let v = run(&text[m.end()..], |c| c.is_ascii_alphanumeric() || "._~+/=-".contains(c));
        if v.len() >= 16 && !made_up(v) && random(v) {
            out.push((m.end()..m.end() + v.len(), "token"));
        }
    }
}

fn run(s: &str, keep: impl Fn(char) -> bool) -> &str {
    &s[..s.find(|c: char| !keep(c)).unwrap_or(s.len())]
}

/// The first `max` bytes of `s`, or less where a character would be split: a line of a megabyte is not searched whole
/// for each name in it.
fn first(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn in_key(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"+/=".contains(&b)
}

/// The lines of a private key are masked one by one: line numbers, indentation and escapes stay, and an edit that
/// copies them finds the file's own text.
fn private_keys(text: &str, out: &mut Vec<Found>) {
    for (i, m) in text.match_indices("-----BEGIN ") {
        let from = i + m.len();
        let Some(end) = first(&text[from..], 80).find("-----") else { continue };
        if !text[from..from + end].contains("PRIVATE KEY") {
            continue;
        }
        let from = from + end + 5;
        let body = first(&text[from..], 16_000);
        let closed = body.find("-----END");
        key_lines(text, from..from + closed.unwrap_or(body.len()), closed.is_some(), out);
    }
    // the end of one whose first lines were cut away
    for (i, m) in text.match_indices("-----END ") {
        if !first(&text[i + m.len()..], 60).split("-----").next().is_some_and(|l| l.ends_with("PRIVATE KEY")) {
            continue;
        }
        let mut from = i.saturating_sub(16_000);
        while !text.is_char_boundary(from) {
            from += 1;
        }
        let before = &text[from..i];
        if before.rfind("-----BEGIN ") > before.rfind("-----END ") {
            continue;
        }
        // as long as whole lines of it follow each other upwards; the last one may be short
        let mut start = i;
        for (n, line) in before.rsplit('\n').enumerate() {
            let whole = line.trim_end().bytes().rev().take_while(|b| in_key(*b)).count();
            if n > 1 && whole < 40 {
                break;
            }
            start = if n == 0 { i - line.len() } else { start - 1 - line.len() };
        }
        key_lines(text, start..i, true, out);
    }
}

/// The lines of a key within `at`: its whole ones, and the short last one when the key is `closed`.
fn key_lines(text: &str, at: Range<usize>, closed: bool, out: &mut Vec<Found>) {
    let mut lines: Vec<Range<usize>> = Vec::new();
    let mut from = at.start;
    while from < at.end {
        let rest = &text[from..at.end];
        let mut len = rest.bytes().take_while(|b| in_key(*b)).count();
        // the mark of an added line in a diff is no part of the key
        let mark = rest.starts_with('+') && text[..from].ends_with('\n');
        let v = &rest[usize::from(mark)..len.max(usize::from(mark))];
        let next = &rest[len..];
        let ends = next.is_empty() || next.starts_with(['\n', '\r', '\\', '"']);
        let whole = v.len() >= 40 && !v.bytes().all(|b| b.is_ascii_hexdigit());
        if whole || (closed && ends && v.len() >= 4 && !lines.is_empty()) {
            lines.push(from + usize::from(mark)..from + len);
        }
        // in a JSON string the lines are parted by a written `\n`
        let gap = ["\\n", "\\r"].iter().find(|g| next.starts_with(**g)).map(|g| g.len());
        len += gap.or(next.chars().next().map(char::len_utf8)).unwrap_or(0);
        from += len;
    }
    if lines.iter().any(|l| l.len() >= 40 && !made_up(&text[l.clone()])) {
        out.extend(lines.into_iter().map(|l| (l, "private-key")));
    }
}

/// The password of `scheme://user:password@host`.
fn addresses(text: &str, out: &mut Vec<Found>) {
    for (i, m) in text.match_indices("://") {
        if !text[..i].ends_with(|c: char| c.is_ascii_alphanumeric()) {
            continue;
        }
        let from = i + m.len();
        let host = run(&text[from..], |c| !c.is_whitespace() && !"/\"'<>\\".contains(c));
        let Some((login, _)) = host.rsplit_once('@') else { continue };
        let Some((user, v)) = login.split_once(':') else { continue };
        let common = ["password", "postgres", "secret", "passwd"].contains(&v.to_ascii_lowercase().as_str());
        if v.len() >= 6 && v.len() <= 256 && v != user && !common && !made_up(v) {
            let at = from + user.len() + 1;
            out.push((at..at + v.len(), "password"));
        }
    }
}

/// `password = "…"`, `"api_key": "…"`, `NAME_TOKEN=…`, `--password …`, `<password>…</password>` and `.netrc`.
fn named(text: &str, out: &mut Vec<Found>) {
    for c in NETRC.captures_iter(text) {
        let v = c.get(1).expect("the value");
        if v.len() >= 4 && !made_up(v.as_str()) {
            out.push((v.range(), "password"));
        }
    }
    for c in NAMED.captures_iter(text) {
        let (all, rest) = (c.get(0).expect("the match"), c.get(1).expect("the rest"));
        let in_name = |b: &u8| b.is_ascii_alphanumeric() || b"_.-".contains(b);
        let before = text.as_bytes()[..all.start()].iter().rev().take(64).take_while(|b| in_name(b)).count();
        let start = all.start() - before;
        let (name, between) = (&text[start..rest.end()], &text[rest.end()..all.end()]);
        let xml = between == ">";
        let flag = between.trim().is_empty();
        // a space parts name and value only after a flag, and a `>` only in a tag
        if (xml && !text[..start].ends_with('<')) || (flag && !name.starts_with("--")) {
            continue;
        }
        // the shell's own folder
        if name == "PWD" {
            continue;
        }
        let Some(kind) = names_secret(name) else { continue };
        let tail = &text[all.end()..];
        let quote = ["\\\"", "\"", "'"].into_iter().find(|q| tail.starts_with(*q));
        let (skip, v) = match quote {
            Some(q) => {
                let inner = first(&tail[q.len()..], 600);
                let line = &inner[..inner.find(['\r', '\n']).unwrap_or(inner.len())];
                let Some(end) = closing(line, q) else { continue };
                (q.len(), &line[..end])
            }
            None => {
                let v = run(tail, |c| c.is_ascii_alphanumeric() || "+/=_.~!@#%^*:-".contains(c));
                // a call, an index or a template goes on where the value stops
                if xml != tail[v.len()..].starts_with("</")
                    || (!xml && tail[v.len()..].starts_with(['(', '[', '{', '<', '$', '`', '\\']))
                {
                    continue;
                }
                (0, v.trim_end_matches(['.', ':']))
            }
        };
        if v.len() < 6 || v.len() > 512 || v.contains(char::is_whitespace) || v.contains("://") || made_up(v) {
            continue;
        }
        let bare = names_secret_last(name);
        let sure = if UUID.is_match(v) { kind != "token" && bare } else { random(v) };
        // a short one counts where nothing says it is a piece of code
        let after = &tail[skip + v.len()..];
        let line = after[..after.find(['\r', '\n']).unwrap_or(after.len())].trim_start();
        let note = line.is_empty() || ["#", "//", ";"].iter().any(|n| line.starts_with(n));
        let tight = flag || between == "=";
        let alone = quote.is_some() || xml || note || (tight && after.starts_with([' ', '\t']));
        let shouted = !name.bytes().any(|b| b.is_ascii_lowercase());
        if sure || (kind == "password" && (bare || shouted) && alone && password(v)) {
            let at = all.end() + skip;
            out.push((at..at + v.len(), kind));
        }
    }
}

/// Whether the word for the secret is the last of the name: `db_password`, not `password_rules`.
fn names_secret_last(name: &str) -> bool {
    words(name).last().is_some_and(|w| names_secret(w).is_some() || w == "key")
}

/// The end of the text quoted by `q`, past the quotes a backslash keeps inside.
fn closing(s: &str, q: &str) -> Option<usize> {
    if q.len() == 2 {
        return s.find(q);
    }
    let mut kept = false;
    s.char_indices().find_map(|(i, c)| {
        let end = !kept && s[i..].starts_with(q);
        kept = !kept && c == '\\';
        end.then_some(i)
    })
}

/// Whether the short value after `password` is one a person chose, not a word or a piece of code.
fn password(v: &str) -> bool {
    v.len() <= 64
        && v.chars().any(|c| c.is_ascii_alphabetic())
        && v.chars().any(|c| c.is_ascii_digit() || "!@#%^*&$?".contains(c))
        && !v.contains(['.', '/', '(', '\\'])
        && !v.contains("::")
}
