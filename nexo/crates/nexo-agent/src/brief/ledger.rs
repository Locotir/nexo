use std::collections::{HashMap, HashSet};

use super::*;

/// How much a fact bears on the task: the task's words it holds, its names thrice.
pub(super) fn bearing(text: &str, q: &BTreeSet<String>, qn: &BTreeSet<String>) -> usize {
    let t = terms(text);
    t.intersection(q).count() + 2 * t.intersection(qn).count()
}

/// A request longer than this is a pasted document or a summary, not a rule to keep.
pub(super) const RULE_REQUEST: usize = 1500;

#[derive(Debug, Default)]
struct FileBase {
    /// The lines of the latest read and where its `Part::ToolResult` sits in `history`.
    read: Option<(usize, usize)>,
    read_at: usize,
    read_loc: Option<(usize, usize)>,
    /// Chronological `(call_id, msg, is_write_not_edit)` calls targeting this file.
    write_calls: Vec<(String, usize, bool)>,
    /// Read in a call of several files, whose lines are not told apart.
    read_in_many: bool,
    last: usize,
}

struct CallMeta {
    tool: String,
    path: Option<String>,
    files: Vec<String>,
    command: Option<String>,
}

/// Task-independent ledger state extracted once per conversation and extendable on append.
#[derive(Default)]
pub(super) struct LedgerBase {
    indexed_len: usize,
    requests: Vec<(usize, String)>,
    failed_calls: HashSet<String>,
    calls: HashMap<String, CallMeta>,
    files: BTreeMap<String, FileBase>,
    /// Latest bash result per command: `(msg, part_idx, is_error)` in sorted command order for stable tie-breaks.
    last_bash: BTreeMap<String, (usize, usize, bool)>,
    plan: Vec<String>,
}

impl LedgerBase {
    pub(super) fn build(history: &[Message]) -> LedgerBase {
        let mut base = LedgerBase::default();
        base.extend(history);
        base
    }

    pub(super) fn extend(&mut self, history: &[Message]) {
        let from = self.indexed_len;
        if from >= history.len() {
            return;
        }
        for (mi, m) in history.iter().enumerate().skip(from) {
            for (pi, p) in m.content.iter().enumerate() {
                match p {
                    Part::Text { text } if m.role == Role::User => {
                        let pw = nexo_core::agent::person_words(text).trim();
                        if is_request(pw) {
                            self.requests.push((mi, pw.to_string()));
                        }
                    }
                    Part::ToolCall { id, name, args } => {
                        let has_paths = nexo_core::tool::has_paths(args);
                        let files = if has_paths { nexo_core::tool::call_paths(args) } else { Vec::new() };
                        let path =
                            (!has_paths).then(|| str_arg(args, &["path", "file_path"]).map(str::to_string)).flatten();
                        let command = str_arg(args, &["command", "cmd"]).map(str::to_string);
                        if let Some(ref p) = path {
                            let f = self.files.entry(p.clone()).or_default();
                            f.last = f.last.max(mi);
                            if writes_file(name) {
                                f.write_calls.push((id.clone(), mi, name == "write"));
                            }
                        }
                        if name == "todo" {
                            if let Some(items) = args.get("items").and_then(Value::as_array) {
                                self.plan.clear();
                                for it in items.iter().take(12) {
                                    let text = it.get("text").and_then(Value::as_str).unwrap_or("");
                                    let status = it.get("status").and_then(Value::as_str).unwrap_or("pending");
                                    let mark = match status {
                                        "done" | "completed" => "x",
                                        "in_progress" => "~",
                                        _ => " ",
                                    };
                                    if !text.is_empty() {
                                        self.plan.push(format!("- [{mark}] {}", one_line(text, 120)));
                                    }
                                }
                            }
                        }
                        self.calls.insert(id.clone(), CallMeta { tool: name.clone(), path, files, command });
                    }
                    Part::ToolResult { call_id, name, content, is_error } => {
                        if *is_error {
                            self.failed_calls.insert(call_id.clone());
                        }
                        let rt = result_text_cow(content);
                        // a read stub points at lines the sub-agent never saw
                        if crate::reads::is_unchanged_note(&rt) {
                            continue;
                        }
                        let (tool, path, files, command) = match self.calls.get(call_id.as_str()) {
                            Some(c) => (c.tool.as_str(), c.path.as_deref(), c.files.as_slice(), c.command.as_deref()),
                            None => (name.as_deref().unwrap_or(""), None, &[][..], None),
                        };
                        if tool == "read" && !*is_error {
                            for p in files {
                                let f = self.files.entry(p.clone()).or_default();
                                f.last = f.last.max(mi);
                                f.read_in_many = true;
                                f.read_at = mi;
                            }
                        }
                        if let Some(p) = path {
                            let f = self.files.entry(p.to_string()).or_default();
                            f.last = f.last.max(mi);
                            if tool == "read" && !*is_error {
                                if let Some(r) = range(&rt) {
                                    f.read = Some(r);
                                    f.read_at = mi;
                                    f.read_loc = Some((mi, pi));
                                }
                            }
                        }
                        if tool == "bash" {
                            if let Some(cmd) = command {
                                self.last_bash.insert(cmd.to_string(), (mi, pi, *is_error));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        self.indexed_len = history.len();
    }

    pub(super) fn for_task(&self, history: &[Message], cwd: &Path, check: bool, task: &str) -> Ledger {
        let (q, qn) = (terms(task), names(task));
        let mut l = Ledger::default();
        if let Some((msg, text)) = self.requests.last() {
            if text.trim() != task.trim() {
                let r = one_line(text, 500);
                if r == one_line(text, usize::MAX) {
                    l.request_at = Some(*msg);
                }
                l.request = Some(r);
            }
        }
        let mut rules: Vec<(usize, String)> = vec![];
        for (_, text) in self.requests.iter().rev().skip(1).filter(|(_, t)| t.len() <= RULE_REQUEST) {
            for sentence in text.split(['\n', ';']).flat_map(|s| s.split(". ")) {
                let low = sentence.to_lowercase();
                let s = one_line(sentence, 200);
                if s.len() >= 8 && MARKERS.iter().any(|m| low.contains(m)) && !rules.iter().any(|(_, x)| *x == s) {
                    rules.push((bearing(&s, &q, &qn), s));
                }
            }
            if rules.len() >= 16 {
                break;
            }
        }
        // those that bear on the task first, the latest first among equals
        rules.sort_by_key(|a| std::cmp::Reverse(a.0));
        l.constraints = rules.into_iter().take(6).map(|(_, s)| s).collect();

        // files the task names first, then the latest
        let mut order: Vec<(&String, &FileBase)> = self.files.iter().collect();
        order.sort_by(|a, b| {
            let (x, y) = (bearing(a.0, &q, &qn) > 0, bearing(b.0, &q, &qn) > 0);
            y.cmp(&x).then(b.1.last.cmp(&a.1.last)).then(a.0.cmp(b.0))
        });
        for (p, f) in order.into_iter().take(12) {
            let (mut written, mut edits, mut changed_at) = (false, 0usize, 0usize);
            for (cid, msg, is_write) in &f.write_calls {
                if self.failed_calls.contains(cid) {
                    continue;
                }
                if *is_write {
                    written = true;
                } else {
                    edits += 1;
                }
                changed_at = *msg;
            }
            let mut what = vec![];
            if let Some((a, b)) = f.read {
                let state = if changed_at > f.read_at {
                    " (changed after)".to_string()
                } else if check {
                    let cur = f.read_loc.and_then(|(mi, pi)| match &history[mi].content[pi] {
                        Part::ToolResult { content, .. } => current(&result_text_cow(content), &resolve(cwd, p)),
                        _ => None,
                    });
                    match cur {
                        Some(true) => " (current)".into(),
                        Some(false) => " (changed on disk since)".into(),
                        None => String::new(),
                    }
                } else {
                    String::new()
                };
                what.push(format!("read lines {a}-{b}{state}"));
            }
            if f.read.is_none() && f.read_in_many {
                what.push(if changed_at > f.read_at { "read (changed after)" } else { "read" }.into());
            }
            if written {
                what.push("written".into());
            }
            if edits > 0 {
                what.push(format!("edited {edits}x"));
            }
            if !what.is_empty() {
                l.files.push(format!("- {}: {}", shown(cwd, p), what.join("; ")));
            }
        }

        // still failing: those that bear on the task, and the latest one since the person's last request
        let since = self.requests.last().map(|(m, _)| *m).unwrap_or(0);
        let mut failing: Vec<(usize, usize, &str, std::borrow::Cow<'_, str>)> = self
            .last_bash
            .iter()
            .filter(|(_, (_, _, err))| *err)
            .map(|(cmd, &(mi, pi, _))| {
                let text = match &history[mi].content[pi] {
                    Part::ToolResult { content, .. } => result_text_cow(content),
                    _ => std::borrow::Cow::Borrowed(""),
                };
                let b = bearing(&format!("{cmd}\n{}", error_lines(&text).join("\n")), &q, &qn);
                (b, mi, cmd.as_str(), text)
            })
            .collect();
        failing.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
        let latest = failing.iter().map(|(_, mi, _, _)| *mi).max().filter(|m| *m > since);
        for (_, _, cmd, text) in failing.into_iter().filter(|(b, mi, _, _)| *b > 0 || Some(*mi) == latest).take(3) {
            let code = text.rsplit_once("[exit code ").and_then(|(_, r)| r.split(']').next());
            let code = code.map(|c| format!("exit {c}")).unwrap_or_else(|| "failed".into());
            let mut out = format!("- `{}` ({code})", one_line(cmd, 120));
            for line in error_lines(&text) {
                out.push_str(&format!("\n    {line}"));
            }
            l.failing.push(out);
        }
        l.plan = self.plan.clone();
        l
    }
}

/// Facts of the conversation, as lines.
#[derive(Debug, Default)]
pub(super) struct Ledger {
    pub(super) request: Option<String>,
    /// The message of the latest request when the ledger states it whole.
    pub(super) request_at: Option<usize>,
    pub(super) constraints: Vec<String>,
    pub(super) files: Vec<String>,
    pub(super) failing: Vec<String>,
    pub(super) plan: Vec<String>,
}

pub(super) const MARKERS: &[&str] = &[
    "don't",
    "do not",
    "never",
    "always",
    "must",
    "only",
    "avoid",
    "without",
    "keep ",
    "prefer",
    "make sure",
    "no ",
    "nunca",
    "siempre",
    "sin ",
    "solo ",
];

impl Ledger {
    /// The facts of `history`, those that bear on `task` first.
    pub(super) fn of(history: &[Message], cwd: &Path, check: bool, task: &str) -> Ledger {
        LedgerBase::build(history).for_task(history, cwd, check, task)
    }

    /// The ledger within `budget` tokens, and how many facts it holds.
    pub(super) fn render(&self, budget: usize) -> (String, usize) {
        let mut out = String::new();
        let mut facts = 0;
        let fits = |out: &str, add: &str| tokens(out) + tokens(add) <= budget;
        if let Some(r) = &self.request {
            let line = format!("The person's latest request: {r}\n");
            if fits(&out, &line) {
                out.push_str(&line);
            }
        }
        let sections: [(&str, &Vec<String>); 4] = [
            ("Constraints the person gave earlier:", &self.constraints),
            ("Files (latest first):", &self.files),
            ("Failing commands:", &self.failing),
            ("Plan:", &self.plan),
        ];
        for (title, items) in sections {
            let mut body = String::new();
            for it in items {
                let it = if title.starts_with("Constraints") { format!("- {it}") } else { it.clone() };
                let add = format!("{it}\n");
                if !fits(&format!("{out}{title}\n{body}"), &add) {
                    break;
                }
                body.push_str(&add);
                facts += 1;
            }
            if !body.is_empty() {
                out.push_str(&format!("{title}\n{body}"));
            }
        }
        (out, facts)
    }
}
