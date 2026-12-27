use super::*;

/// What every search of one file shares.
pub(super) struct Search {
    pub(super) re: Regex,
    /// `re` over bytes, for the compiled programs met (None if the pattern does not build so).
    pub(super) in_programs: Option<regex::bytes::Regex>,
    pub(super) multiline: bool,
    pub(super) files_only: bool,
    pub(super) context: usize,
    /// Matches of one file kept for the answer (`max_per_file`, and never more than `max_results`).
    pub(super) keep: usize,
    pub(super) cwd: PathBuf,
}

pub(super) enum FileOut {
    /// Binary, or nothing to say.
    Skip,
    /// A compiled program whose bytes hold a match.
    Program(String, nexo_binmagic::Compiled),
    /// UTF-16 text, which a search for UTF-8 patterns does not read.
    Wide(String),
    TooBig,
    Unreadable,
    Hits {
        shown: String,
        total: usize,
        /// The lines of each of the first `keep` matches, with their context.
        chunks: Vec<Vec<String>>,
    },
}

impl Search {
    /// A matching line for the answer. A line longer than `LINE_CHARS` whose match does not end inside the head cut
    /// is shown as a window of `LINE_CHARS` chars centred on the match, with the line's length and the match's
    /// 1-based char column; otherwise it keeps the head cut. In a multi-line search a line the pattern does not
    /// match whole (it matched across lines) keeps the head cut too.
    fn match_line(&self, l: &str) -> String {
        let len = l.chars().count();
        if len <= LINE_CHARS {
            return cut_line(l, LINE_CHARS);
        }
        // the window may begin or end inside a key
        let l = &*nexo_core::secrets::hide(l);
        let len = l.chars().count();
        let Some(m) = self.re.find(l).filter(|_| len > LINE_CHARS) else {
            return cut_line(l, LINE_CHARS);
        };
        let col = l[..m.start()].chars().count();
        let width = l[m.start()..m.end()].chars().count();
        // the head cut shows the first LINE_CHARS - 1 chars: a match that ends within them is seen whole there
        if col + width < LINE_CHARS {
            return cut_line(l, LINE_CHARS);
        }
        let width = width.min(LINE_CHARS);
        let start = col.saturating_sub((LINE_CHARS - width) / 2).min(len - LINE_CHARS);
        let window: String = l.chars().skip(start).take(LINE_CHARS).collect();
        let tail = if start + LINE_CHARS < len { "…" } else { "" };
        format!("[{len} chars; match at char {}] …{window}{tail}", col + 1)
    }

    pub(super) fn file(&self, f: &Path) -> FileOut {
        match std::fs::metadata(f) {
            Ok(m) if m.len() > MAX_FILE_BYTES => return FileOut::TooBig,
            Ok(_) => {}
            Err(_) => return FileOut::Unreadable,
        }
        let Ok(bytes) = std::fs::read(f) else {
            return FileOut::Unreadable;
        };
        if is_binary(&bytes) {
            if utf16_text(&bytes).is_some() {
                return FileOut::Wide(display_path(&self.cwd, f));
            }
            let held = |re: &regex::bytes::Regex| re.is_match(&bytes);
            return match nexo_binmagic::kind_of(&bytes) {
                Some(kind) if self.in_programs.as_ref().is_some_and(held) => {
                    FileOut::Program(display_path(&self.cwd, f), kind)
                }
                _ => FileOut::Skip,
            };
        }
        let text = String::from_utf8_lossy(&bytes);
        // the first and last line (0-based) of each match
        let mut spans: Vec<(usize, usize)> = Vec::new();
        let mut lines: Vec<&str> = Vec::new();
        if self.multiline {
            lines = text.lines().collect();
            let nl: Vec<usize> = text.match_indices('\n').map(|(i, _)| i).collect();
            let line_of = |off: usize| nl.partition_point(|&p| p < off);
            for m in self.re.find_iter(&text) {
                let a = line_of(m.start());
                let b = line_of(if m.end() > m.start() { m.end() - 1 } else { m.start() });
                if spans.last().is_some_and(|&(_, e)| a <= e) {
                    continue; // a second match on lines already shown
                }
                spans.push((a, b.max(a)));
            }
        } else if self.context > 0 && !self.files_only {
            lines = text.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                if self.re.is_match(line) {
                    spans.push((i, i));
                }
            }
        } else {
            // no line is needed again afterwards: do not hold them all
            for (i, line) in text.lines().enumerate() {
                if self.re.is_match(line) {
                    spans.push((i, i));
                }
            }
        }
        if spans.is_empty() {
            return FileOut::Skip;
        }
        nexo_core::secrets::learn(&text);
        let shown = display_path(&self.cwd, f);
        let total = spans.len();
        let mut chunks: Vec<Vec<String>> = Vec::new();
        if !self.files_only {
            if lines.is_empty() {
                // plain search without context: the lines of the few matches kept are read again
                let wanted: std::collections::BTreeSet<usize> = spans.iter().take(self.keep).map(|&(a, _)| a).collect();
                let last = wanted.last().copied().unwrap_or(0);
                lines = vec![""; last + 1];
                for (i, l) in text.lines().enumerate().take(last + 1) {
                    if wanted.contains(&i) {
                        lines[i] = l;
                    }
                }
            }
            for &(a, b) in spans.iter().take(self.keep) {
                let mut items: Vec<String> = Vec::new();
                if self.context > 0 {
                    for (j, l) in lines.iter().enumerate().take(a).skip(a.saturating_sub(self.context)) {
                        items.push(format!("{shown}-{}- {}", j + 1, cut_line(l, LINE_CHARS)));
                    }
                }
                let last = b.min(a + MAX_SPAN_LINES - 1);
                for (j, l) in lines.iter().enumerate().take(last + 1).skip(a) {
                    items.push(format!("{shown}:{}: {}", j + 1, self.match_line(l)));
                }
                if b > last {
                    items.push(format!("{shown}:… {} more lines in this match", b - last));
                }
                if self.context > 0 {
                    for (j, l) in lines.iter().enumerate().skip(b + 1).take(self.context) {
                        items.push(format!("{shown}-{}- {}", j + 1, cut_line(l, LINE_CHARS)));
                    }
                    items.push("--".into());
                }
                chunks.push(items);
            }
        }
        FileOut::Hits { shown, total, chunks }
    }
}

/// The answer being put together from the files in path order.
#[derive(Default)]
pub(super) struct Merge {
    pub(super) items: Vec<String>,
    pub(super) total: usize,
    pub(super) shown_total: usize,
    /// Matches not shown (over `max_results` or `max_per_file`) and the files that hold them.
    pub(super) left: usize,
    pub(super) left_files: usize,
    pub(super) hit_files: usize,
    pub(super) too_big: usize,
    pub(super) unreadable: usize,
    /// The UTF-16 text files passed over: the first few, and how many in all.
    pub(super) wide: (Vec<String>, usize),
    /// Files searched and files in all, when the counting was stopped early.
    pub(super) counting_stopped: Option<(usize, usize)>,
    /// The compiled programs that hold a match: the first few, and how many in all.
    pub(super) programs: (Vec<(String, nexo_binmagic::Compiled)>, usize),
}

impl Merge {
    pub(super) fn add(&mut self, out: FileOut, max: usize, max_per_file: usize, files_only: bool) {
        match out {
            FileOut::Skip => {}
            FileOut::Program(shown, kind) => {
                if self.programs.0.len() < PROGRAMS_NAMED {
                    self.programs.0.push((shown, kind));
                }
                self.programs.1 += 1;
            }
            FileOut::Wide(shown) => {
                if self.wide.0.len() < PROGRAMS_NAMED {
                    self.wide.0.push(shown);
                }
                self.wide.1 += 1;
            }
            FileOut::TooBig => self.too_big += 1,
            FileOut::Unreadable => self.unreadable += 1,
            FileOut::Hits { shown, total, chunks } => {
                self.total += total;
                if files_only {
                    self.hit_files += 1;
                    if self.items.len() < max {
                        self.items.push(shown);
                    }
                    return;
                }
                let take = chunks.len().min(max.saturating_sub(self.shown_total)).min(max_per_file);
                for c in chunks.into_iter().take(take) {
                    self.items.extend(c);
                }
                self.shown_total += take;
                let file_left = total - take;
                if file_left > 0 {
                    self.left += file_left;
                    self.left_files += 1;
                    // a file past `max_results` shows nothing, so there is nothing to put the note under
                    if take > 0 {
                        self.items.push(format!("… {file_left} more in this file"));
                    }
                }
            }
        }
    }
}
