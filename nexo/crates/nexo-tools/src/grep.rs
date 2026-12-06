//! `grep`: lines matching a regular expression, across a tree or in one file.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static GREP_ACTIVE: AtomicUsize = AtomicUsize::new(0);

fn grep_semaphore() -> &'static tokio::sync::Semaphore {
    static SEM: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
    SEM.get_or_init(|| {
        let permits = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(2, 6);
        tokio::sync::Semaphore::new(permits)
    })
}

struct ActiveGrepGuard;
impl Drop for ActiveGrepGuard {
    fn drop(&mut self) {
        GREP_ACTIVE.fetch_sub(1, Ordering::AcqRel);
    }
}

use async_trait::async_trait;
use globset::GlobBuilder;
use ignore::WalkState;
use nexo_core::{Compact, Tool, ToolContext, ToolDisplay, ToolKind, ToolOutput, ToolSpec};
use regex::{Regex, RegexBuilder};
use serde_json::{json, Value};

use crate::glob::{walker, Links};
use crate::program::{bin_call, bin_offered, callable, quoted, slash};
use crate::util::{bool_arg, cut_line, display_path, int_arg, is_binary, outside_note, resolve, str_arg, utf16_text};

/// Files larger than this are not searched (logs, bundles, data).
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// A search stops after this long and says so.
pub const TIME_CAP: Duration = Duration::from_secs(20);

pub const DEFAULT_MAX_RESULTS: u64 = 200;
/// One file shows at most this many matches by default: in recorded sessions 6 % of the files with hits
/// held more than 20, and one such file could fill the whole answer while the others got nothing.
pub const DEFAULT_MAX_PER_FILE: u64 = 20;
/// Files searched together before their answers are merged in path order.
const BATCH: usize = 128;
/// Once this many matches are left out of the answer, the rest of the files are not counted (the answer says so).
const COUNT_LEFT_UP_TO: usize = 2000;
const LINE_CHARS: usize = 300;
/// A multi-line match shows at most this many of its lines.
const MAX_SPAN_LINES: usize = 10;

pub struct Grep;

#[async_trait]
impl Tool for Grep {
    fn name(&self) -> &str {
        "grep"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "grep".into(),
            description: "Search file contents with a regex (Rust syntax) under a \
                          directory or in one file; gitignored and binary files are skipped. Returns \
                          `path:line: text` per match (`context` lines around it), or \
                          only the matching files with `files_only`. At most `max_results` (200) matches, \
                          `max_per_file` (20) per file."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "pattern": {"type": "string"},
                    "path": {"type": "string", "description": "Default: the working directory."},
                    "glob": {"type": "string", "description": "Only files whose name matches, e.g. `*.rs`; with a `/` or `**` the path under `path` is matched."},
                    "case_insensitive": {"type": "boolean"},
                    "context": {"type": "integer", "minimum": 0},
                    "files_only": {"type": "boolean"},
                    "max_results": {"type": "integer", "minimum": 1},
                    "max_per_file": {"type": "integer"},
                    "multiline": {"type": "boolean", "description": "Match across lines (`\\n` in the pattern, `.` also matches a newline)."}
                },
                "required": ["pattern"]
            }),
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact {
            description: "Regex search (Rust syntax) of file contents under `path` (default: working directory); returns `path:line: text`.",
            params: &[
                ("glob", "File name filter, e.g. `*.rs`"),
                ("context", "Lines around a match"),
                ("files_only", "List files only"),
                ("max_results", "Default 200"),
                ("max_per_file", "Default 20"),
                ("multiline", "Match across lines"),
            ],
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Search
    }

    fn summary(&self, args: &Value) -> String {
        match (str_arg(args, "pattern"), str_arg(args, "path")) {
            (Some(p), Some(d)) => format!("grep /{}/ in {d}", cut_line(p, 60)),
            (Some(p), None) => format!("grep /{}/", cut_line(p, 60)),
            _ => "grep (no pattern)".into(),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(pattern) = str_arg(&args, "pattern") else {
            return ToolOutput::error("grep: `pattern` is required");
        };
        // a bounded compiled size: a pattern like `(a{1000}){1000}` is refused, not built
        let multiline = bool_arg(&args, "multiline");
        let crlf = multiline && !names_carriage_return(pattern);
        let re = match RegexBuilder::new(pattern)
            .case_insensitive(bool_arg(&args, "case_insensitive"))
            .multi_line(multiline)
            // CRLF files: without this `$` and `^` never see the line break because the `\r` sits before the `\n`
            .crlf(crlf)
            .dot_matches_new_line(multiline)
            .size_limit(2 << 20)
            .build()
        {
            Ok(r) => r,
            Err(e) => return ToolOutput::error(format!("grep: bad pattern `{pattern}`: {e}")),
        };
        // the same pattern over raw bytes: a compiled program is not text, yet holds names and strings
        let in_programs = regex::bytes::RegexBuilder::new(pattern)
            .case_insensitive(bool_arg(&args, "case_insensitive"))
            .multi_line(multiline)
            // as above: `$` and `^` must see CRLF line ends in the byte search too
            .crlf(crlf)
            .dot_matches_new_line(multiline)
            .size_limit(2 << 20)
            .build()
            .ok();
        let strings_grep = match bool_arg(&args, "case_insensitive") {
            true => format!("(?i){pattern}"),
            false => pattern.to_string(),
        };
        // as in `glob`: a pattern with a directory part matches the path under `path`, else the name
        let glob_arg = str_arg(&args, "glob");
        let by_name = glob_arg.map(|g| !g.contains('/') && !g.contains("**")).unwrap_or(true);
        let name_filter = match glob_arg {
            Some(g) => match GlobBuilder::new(g).literal_separator(!by_name).build() {
                Ok(g) => Some(g.compile_matcher()),
                Err(e) => return ToolOutput::error(format!("grep: bad glob `{g}`: {e}")),
            },
            None => None,
        };
        let root = resolve(&ctx.cwd, str_arg(&args, "path").unwrap_or("."));
        let shown_root = format!("{}{}", display_path(&ctx.cwd, &root), outside_note(&ctx.cwd, &root));
        if !root.exists() {
            return ToolOutput::error(format!("grep: {shown_root} does not exist"));
        }
        if root.is_file() {
            if let Ok(m) = std::fs::metadata(&root) {
                if m.len() > MAX_FILE_BYTES {
                    if let Some(kind) = nexo_binmagic::kind_at(&root) {
                        let file = display_path(&ctx.cwd, &root);
                        let facts = kind.facts(Some(m.len()));
                        return ToolOutput::error(match strings_call(&file, &strings_grep, bin_offered(ctx)) {
                            Some(call) => format!("grep: {shown_root} is not text: {facts}; {call} lists the matches"),
                            None => format!("grep: {shown_root} is not text: {facts}"),
                        });
                    }
                    return ToolOutput::error(format!(
                        "grep: {shown_root} is too large to search here ({} MiB); use `bash` with grep",
                        m.len() >> 20
                    ));
                }
            }
        }
        let context = int_arg(&args, "context").unwrap_or(0) as usize;
        let files_only = bool_arg(&args, "files_only");
        let max = int_arg(&args, "max_results").unwrap_or(DEFAULT_MAX_RESULTS).max(1) as usize;
        let max_per_file = int_arg(&args, "max_per_file").unwrap_or(DEFAULT_MAX_PER_FILE).max(1) as usize;
        let search = Search {
            re,
            in_programs,
            multiline,
            files_only,
            context,
            keep: max_per_file.min(max),
            cwd: ctx.cwd.clone(),
        };
        // Bound concurrent searches across sub-agents so N parallel greps cannot explode OS threads.
        let _permit = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => return ToolOutput::error("grep: cancelled"),
            p = grep_semaphore().acquire() => match p {
                Ok(p) => p,
                Err(_) => return ToolOutput::error("grep: the search failed unexpectedly"),
            },
        };
        let root2 = root.clone();
        let joined = tokio::task::spawn_blocking(move || {
            let active = GREP_ACTIVE.fetch_add(1, Ordering::AcqRel) + 1;
            let _active_guard = ActiveGrepGuard;
            let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 8);
            let threads = (cpus / active.max(1)).max(1);
            let deadline = Instant::now() + TIME_CAP;
            let mut cut = false;
            // files that hold keys are searched only when named as `path` (the permission asks then)
            let mut kept_out = 0usize;
            let mut skipped_links = Links::default();
            let mut files: Vec<PathBuf> = if root2.is_file() {
                vec![root2.clone()]
            } else if threads <= 1 {
                let mut v = Vec::new();
                for entry in walker(&root2).build() {
                    if Instant::now() > deadline {
                        cut = true;
                        break;
                    }
                    let Ok(e) = entry else { continue };
                    let kind = e.file_type();
                    let is_link = e.depth() > 0 && kind.is_some_and(|t| t.is_symlink());
                    if !is_link && !kind.is_some_and(|t| t.is_file()) {
                        continue;
                    }
                    let p = e.into_path();
                    let hit = |g: &globset::GlobMatcher| {
                        if by_name {
                            p.file_name().map(|n| g.is_match(std::path::Path::new(n))).unwrap_or(false)
                        } else {
                            g.is_match(p.strip_prefix(&root2).unwrap_or(&p))
                        }
                    };
                    if is_link {
                        skipped_links.count(&p, name_filter.as_ref().map(hit).unwrap_or(true));
                        continue;
                    }
                    if nexo_core::paths::holds_keys(&p) {
                        kept_out += 1;
                        continue;
                    }
                    if name_filter.as_ref().map(hit).unwrap_or(true) {
                        v.push(p);
                    }
                }
                v
            } else {
                let found = Mutex::new((Vec::<PathBuf>::new(), 0usize));
                let timed_out = AtomicBool::new(false);
                let links = Mutex::new(Links::default());
                walker(&root2).threads(threads).build_parallel().run(|| {
                    let (timed_out, root2, name_filter, links) = (&timed_out, &root2, &name_filter, &links);
                    let mut hand = Hand { into: &found, files: Vec::new(), kept_out: 0 };
                    Box::new(move |entry| {
                        if Instant::now() > deadline {
                            timed_out.store(true, Ordering::Relaxed);
                            return WalkState::Quit;
                        }
                        let Ok(e) = entry else { return WalkState::Continue };
                        let kind = e.file_type();
                        let is_link = e.depth() > 0 && kind.is_some_and(|t| t.is_symlink());
                        if !is_link && !kind.is_some_and(|t| t.is_file()) {
                            return WalkState::Continue;
                        }
                        let p = e.into_path();
                        let hit = |g: &globset::GlobMatcher| {
                            if by_name {
                                p.file_name().map(|n| g.is_match(std::path::Path::new(n))).unwrap_or(false)
                            } else {
                                g.is_match(p.strip_prefix(root2).unwrap_or(&p))
                            }
                        };
                        if is_link {
                            // not followed; counted so that an empty answer can say links were passed over
                            if let Ok(mut l) = links.lock() {
                                l.count(&p, name_filter.as_ref().map(hit).unwrap_or(true));
                            }
                            return WalkState::Continue;
                        }
                        if nexo_core::paths::holds_keys(&p) {
                            hand.kept_out += 1;
                            return WalkState::Continue;
                        }
                        if name_filter.as_ref().map(hit).unwrap_or(true) {
                            hand.files.push(p);
                        }
                        WalkState::Continue
                    })
                });
                cut = timed_out.load(Ordering::Relaxed);
                let (v, k) = found.into_inner().unwrap_or_default();
                kept_out = k;
                skipped_links = links.into_inner().unwrap_or_default();
                v
            };
            // the threads finish in any order; the answer is always in path order
            files.sort();
            let mut m = Merge::default();
            let mut searched = 0usize;
            for batch in files.chunks(BATCH) {
                if Instant::now() > deadline {
                    cut = true;
                    break;
                }
                if threads <= 1 || batch.len() <= 4 {
                    for path in batch {
                        if Instant::now() > deadline {
                            cut = true;
                            break;
                        }
                        let out = search.file(path);
                        m.add(out, max, max_per_file, files_only);
                        searched += 1;
                    }
                } else {
                    // a batch is searched by several threads and merged in path order, so the answer does not
                    // depend on which thread was faster
                    let next = AtomicUsize::new(0);
                    let outs: Vec<Mutex<Option<FileOut>>> = batch.iter().map(|_| Mutex::new(None)).collect();
                    std::thread::scope(|sc| {
                        for _ in 0..threads.min(batch.len()) {
                            sc.spawn(|| loop {
                                let i = next.fetch_add(1, Ordering::Relaxed);
                                if i >= batch.len() || Instant::now() > deadline {
                                    break;
                                }
                                let out = search.file(&batch[i]);
                                if let Ok(mut slot) = outs[i].lock() {
                                    *slot = Some(out);
                                }
                            });
                        }
                    });
                    for slot in outs {
                        match slot.into_inner().ok().flatten() {
                            Some(out) => m.add(out, max, max_per_file, files_only),
                            None => {
                                cut = true;
                                break;
                            }
                        }
                        searched += 1;
                    }
                }
                if cut {
                    break;
                }
                // Past `max_results` the rest of the search only counts. Enough has been counted for the
                // model to see how broad the pattern is: stop here, between batches, so that the answer
                // is the same on every run.
                if !files_only && m.left >= COUNT_LEFT_UP_TO && searched < files.len() {
                    m.counting_stopped = Some((searched, files.len()));
                    break;
                }
            }
            (m, cut, kept_out, skipped_links)
        })
        .await;
        let Ok((m, cut, kept_out, skipped_links)) = joined else {
            return ToolOutput::error("grep: the search failed unexpectedly");
        };
        let Merge {
            items,
            total,
            left,
            left_files,
            hit_files,
            too_big,
            unreadable,
            counting_stopped,
            programs,
            wide,
            ..
        } = m;
        let mut content = if total == 0 {
            let mut s = format!("grep: no match for `{pattern}` in {shown_root}");
            if !multiline && (pattern.contains('\n') || pattern.contains("\\n")) {
                s.push_str(". Patterns are matched line by line; set `multiline: true` to match across lines.");
            }
            s
        } else if !files_only && left > 0 {
            let matches = if left == 1 { "match" } else { "matches" };
            let files = nexo_core::count(left_files, "file");
            match counting_stopped {
                // the counts are what the files searched so far hold
                Some((done, all)) => format!(
                    "{}\n… at least {left} more {matches} in at least {files} (at least {total} in all; counting stopped after {done} of {all} files); narrow the pattern or the path",
                    items.join("\n")
                ),
                None => format!(
                    "{}\n… {left} more {matches} in {files} ({total} in all); narrow the pattern or the path",
                    items.join("\n")
                ),
            }
        } else if files_only {
            let mut s = format!(
                "{} in {}\n{}",
                nexo_core::count(total, "match"),
                nexo_core::count(hit_files, "file"),
                items.join("\n")
            );
            if hit_files > items.len() {
                let more = hit_files - items.len();
                s.push_str(&format!("\n… {more} more {}", if more == 1 { "file" } else { "files" }));
            }
            s
        } else {
            items.join("\n")
        };
        // what a link leads to is missing from any answer, not only an empty one
        if let Some(note) = skipped_links.note() {
            content.push('\n');
            content.push_str(&note);
        }
        if let Some(line) = programs_line(&programs, &strings_grep, bin_offered(ctx)) {
            content.push('\n');
            content.push_str(&line);
        }
        // a UTF-16 file is not binary to its owner, and a silent skip would read as "no match there"
        if wide.1 > 0 {
            let more = wide.1 - wide.0.len();
            let rest = if more > 0 { format!(" and {more} more") } else { String::new() };
            content.push_str(&format!("\n[UTF-16 text not searched, grep reads UTF-8: {}{rest}]", wide.0.join(", ")));
        }
        if too_big > 0 {
            content.push_str(&format!(
                "\n[{} over {} MiB not searched; use `bash` with grep for those]",
                nexo_core::count(too_big, "file"),
                MAX_FILE_BYTES >> 20
            ));
        }
        if unreadable > 0 {
            content.push_str(&format!("\n[{} could not be read]", nexo_core::count(unreadable, "file")));
        }
        if kept_out > 0 {
            content.push_str(&format!(
                "\n[{} that may hold keys (.env, private keys, credentials) not searched; name one as `path` to search it]",
                nexo_core::count(kept_out, "file")
            ));
        }
        if cut {
            content
                .push_str(&format!("\n[search stopped after {} s; narrow the path or the glob]", TIME_CAP.as_secs()));
        }
        ToolOutput::ok(content).with_display(ToolDisplay::List { items })
    }
}

mod search;
use search::{FileOut, Merge, Search};

/// True when the pattern names a carriage return itself (`\r`, a hex or unicode escape, or the raw character).
/// In CRLF mode `$` is false between the `\r` and the `\n`, so a pattern that already spells out the `\r` before its
/// `$` (like `foo\r$`) would stop matching; those patterns keep the plain line-feed semantics they were written for.
fn names_carriage_return(pattern: &str) -> bool {
    pattern.contains('\r')
        || pattern.contains("\\r")
        || pattern.contains("\\x")
        || pattern.contains("\\u")
        || pattern.contains("\\U")
}

/// The compiled programs a search names in its line about them.
const PROGRAMS_NAMED: usize = 3;

/// The call that lists the strings of `file` that hold `pattern`; without the pattern when it cannot be written
/// into a call, and None when the name cannot.
fn strings_call(file: &str, pattern: &str, tool: bool) -> Option<String> {
    let file = slash(file);
    if !callable(&file) {
        return None;
    }
    let file = quoted(&file);
    Some(match callable(pattern) {
        true => bin_call(&format!("strings {file} --grep {}", quoted(pattern)), tool),
        false => bin_call(&format!("strings {file}"), tool),
    })
}

/// One line on the compiled programs whose bytes hold a match: what the first is and the call that lists its
/// matching strings.
fn programs_line(
    programs: &(Vec<(String, nexo_binmagic::Compiled)>, usize),
    pattern: &str,
    tool: bool,
) -> Option<String> {
    let (named, all) = programs;
    let (first, kind) = named.first()?;
    let call = strings_call(first, pattern, tool)?;
    if *all == 1 {
        return Some(format!("[{first} holds a match and is not text: {}; {call} lists it]", kind.facts(None)));
    }
    let names: Vec<&str> = named.iter().map(|(f, _)| f.as_str()).collect();
    let more = all - names.len();
    let rest = if more > 0 { format!(" and {more} more") } else { String::new() };
    Some(format!(
        "[{all} compiled programs hold a match and are not text: {}{rest}; {call} lists it in {first} ({})]",
        names.join(", "),
        kind.facts(None)
    ))
}

/// What one walker thread found, handed in when the thread is done.
struct Hand<'a> {
    into: &'a Mutex<(Vec<PathBuf>, usize)>,
    files: Vec<PathBuf>,
    kept_out: usize,
}

impl Drop for Hand<'_> {
    fn drop(&mut self) {
        if let Ok(mut all) = self.into.lock() {
            all.0.append(&mut self.files);
            all.1 += self.kept_out;
        }
    }
}

#[cfg(test)]
mod tests;
