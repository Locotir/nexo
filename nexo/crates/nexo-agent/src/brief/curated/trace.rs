use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolKind {
    Read,
    Write,
    Exec,
    Search,
    Other,
}

#[derive(Debug, Clone)]
pub(super) struct Info {
    pub(super) kind: ToolKind,
    pub(super) path: Option<String>,
    pub(super) command: Option<String>,
}

/// `tools.classify`: the kind of a tool by its name, its path and command by the usual argument keys.
pub(super) fn classify(name: &str, args: Option<&Value>) -> Info {
    const KINDS: &[(ToolKind, &[&str])] = &[
        (
            ToolKind::Write,
            &["edit", "write", "create", "patch", "replace", "insert", "apply", "multiedit", "str_replace"],
        ),
        (ToolKind::Read, &["read", "view", "open", "cat", "get_file", "fetch_file"]),
        (ToolKind::Search, &["grep", "glob", "search", "find", "list", "ls"]),
        (ToolKind::Exec, &["bash", "shell", "exec", "run", "terminal", "command"]),
    ];
    let args = args.and_then(Value::as_object);
    let first = |keys: &[&str]| {
        let args = args?;
        keys.iter().find_map(|k| args.get(*k).and_then(Value::as_str)).filter(|s| !s.is_empty()).map(str::to_string)
    };
    // a call of several files (`paths`) has no one path: its output is not one file's
    let many = args.is_some_and(|a| a.get("paths").and_then(Value::as_array).is_some_and(|l| !l.is_empty()));
    let path =
        first(&["file_path", "path", "filepath", "filename", "target_file", "file", "notebook_path"]).filter(|_| !many);
    let command = first(&["command", "cmd", "script"]);
    let mut kind = KINDS.iter().find(|(_, pats)| py::contains_any_folded(name, pats)).map_or(ToolKind::Other, |k| k.0);
    if kind == ToolKind::Other && command.is_some() {
        kind = ToolKind::Exec;
    }
    Info { kind, path, command }
}

// ------------------------------------------------------------ the trace

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    User,
    Text,
    Thinking,
    Call,
    Result,
}

pub(super) struct Chunk {
    /// Line range in the unit's text; the whole unit when None.
    pub(super) lines: Option<(usize, usize)>,
    pub(super) words: Set,
    pub(super) terms: Set,
    pub(super) error: bool,
}

pub(super) struct Unit {
    pub(super) msg: usize,
    pub(super) block: usize,
    pub(super) kind: Kind,
    pub(super) tool: String,
    pub(super) tokens: usize,
    pub(super) words: Set,
    pub(super) text: String,
    pub(super) info: Option<Info>,
    pub(super) chunks: Vec<Chunk>,
    pub(super) terms: Set,
}

/// The key a tool id has in the map of tool calls (its JSON text).
pub(super) fn key(v: Option<&Value>, missing: &Value) -> String {
    v.unwrap_or(missing).to_string()
}

pub(super) struct Trace<'a> {
    pub(super) msgs: Vec<Cow<'a, Value>>,
    pub(super) units: Vec<Unit>,
    /// Message -> its units `[lo, hi)`.
    pub(super) by_msg: Vec<(usize, usize)>,
    /// Path -> messages that wrote it.
    pub(super) writes: HashMap<String, Vec<usize>>,
}

impl<'a> Trace<'a> {
    pub(super) fn new(msgs: Vec<Cow<'a, Value>>, lex: &mut Lex) -> Trace<'a> {
        let mut units = vec![];
        let mut by_msg = vec![];
        let mut tool_names: HashMap<String, String> = HashMap::new();
        let mut calls: HashMap<String, Info> = HashMap::new();
        let mut writes: HashMap<String, Vec<usize>> = HashMap::new();
        let mut write_calls: Vec<(String, String, usize)> = vec![];
        let mut failed: std::collections::HashSet<String> = std::collections::HashSet::new();
        let (null, empty) = (Value::Null, Value::String(String::new()));
        for (mi, m) in msgs.iter().enumerate() {
            let lo = units.len();
            let user = m.get("role").and_then(Value::as_str) == Some("user");
            for (bi, b) in blocks(m.get("content")).iter().enumerate() {
                let Some(o) = b.as_object() else { continue };
                let ty = o.get("type").and_then(Value::as_str);
                let (kind, tool, text, said) = match (user, ty) {
                    (true, Some("text")) => (Kind::User, String::new(), None, str_of(o, "text")),
                    (true, Some("tool_result")) => {
                        let tool = tool_names.get(&key(o.get("tool_use_id"), &null)).cloned();
                        (Kind::Result, tool.unwrap_or_else(|| "?".into()), Some(text_of(o.get("content"))), "")
                    }
                    (false, Some("text")) => (Kind::Text, String::new(), None, str_of(o, "text")),
                    (false, Some("thinking")) => (Kind::Thinking, String::new(), None, str_of(o, "thinking")),
                    (false, Some("tool_use")) => {
                        let name = str_of(o, "name").to_string();
                        tool_names.insert(key(o.get("id"), &null), name.clone());
                        (Kind::Call, name, Some(flat(o.get("input"))), "")
                    }
                    _ => continue,
                };
                // the text the unit stands for; the person's and the agent's words fall back on the reasoning
                let text = text.unwrap_or_else(|| {
                    [str_of(o, "text"), str_of(o, "thinking")].into_iter().find(|s| !s.is_empty()).unwrap_or("").into()
                });
                let info = match kind {
                    Kind::Call => {
                        let info = classify(str_of(o, "name"), o.get("input"));
                        let id = key(o.get("id"), &empty);
                        if let (Some(p), ToolKind::Write) = (&info.path, info.kind) {
                            write_calls.push((id.clone(), p.clone(), mi));
                        }
                        calls.insert(id, info.clone());
                        Some(info)
                    }
                    Kind::Result => {
                        let id = key(o.get("tool_use_id"), &empty);
                        if o.get("is_error").and_then(Value::as_bool) == Some(true) {
                            failed.insert(id.clone());
                        }
                        calls.get(&id).cloned()
                    }
                    _ => None,
                };
                let (chunks, words, terms) = if kind == Kind::Result {
                    let chunks: Vec<Chunk> = split_paragraph_bytes(&text)
                        .into_iter()
                        .map(|(a, b, ba, bb)| {
                            let part = &text[ba..bb];
                            let (terms, words) = lex.analyze(part);
                            Chunk { lines: Some((a, b)), words, terms, error: is_error(part) }
                        })
                        .collect();
                    let terms = union_refs(chunks.iter().map(|c| c.terms.as_slice()));
                    let words = union_refs(chunks.iter().map(|c| c.words.as_slice()));
                    (chunks, words, terms)
                } else {
                    let (terms, names) = lex.analyze(&text);
                    let words = if kind == Kind::Call || said == text { names } else { lex.words(said) };
                    let chunk = Chunk { lines: None, words: words.clone(), terms: terms.clone(), error: false };
                    (vec![chunk], words, terms)
                };
                units.push(Unit { msg: mi, block: bi, kind, tool, tokens: est(b), words, text, info, chunks, terms });
            }
            by_msg.push((lo, units.len()));
        }
        // a write counts at its call unless its result says it failed (one still running counts)
        for (id, p, mi) in write_calls {
            if !failed.contains(&id) {
                writes.entry(p).or_default().push(mi);
            }
        }
        Trace { msgs, units, by_msg, writes }
    }

    pub(super) fn role(&self, mi: usize) -> Option<&str> {
        self.msgs[mi].get("role").and_then(Value::as_str)
    }

    pub(super) fn requests(&self, mi: usize) -> impl Iterator<Item = usize> + '_ {
        let (lo, hi) = self.by_msg[mi];
        (lo..hi).filter(|&i| self.units[i].kind == Kind::User && is_request(&self.units[i].text))
    }

    /// A user message that carries a request of the person and no tool results.
    pub(super) fn starts_turn(&self, mi: usize) -> bool {
        if mi == 0 {
            return true;
        }
        if self.role(mi) != Some("user") {
            return false;
        }
        let (lo, hi) = self.by_msg[mi];
        !(lo..hi).any(|i| self.units[i].kind == Kind::Result) && self.requests(mi).next().is_some()
    }

    /// What a span is: `the person`, `the main agent`, `read src/x.rs`, `bash cargo test`...
    pub(super) fn label(&self, i: usize) -> String {
        let u = &self.units[i];
        match u.kind {
            Kind::User => return "the person".into(),
            Kind::Text => return "the main agent".into(),
            _ => {}
        }
        let path = u.info.as_ref().and_then(|x| x.path.as_deref());
        if u.kind == Kind::Call {
            return py::strip(&format!("{} {}", u.tool, path.unwrap_or(""))).to_string();
        }
        let mut cmd = String::new();
        if u.msg > 0 {
            let blocks_here = blocks(self.msgs[u.msg].get("content"));
            let id = blocks_here[u.block].get("tool_use_id").unwrap_or(&Value::Null);
            for c in blocks(self.msgs[u.msg - 1].get("content")) {
                if type_of(&c) == Some("tool_use") && c.get("id").unwrap_or(&Value::Null) == id {
                    let input = c.get("input").filter(|v| !is_falsy(v));
                    let name = c.get("name").and_then(Value::as_str).unwrap_or("");
                    cmd = classify(name, input).command.unwrap_or_default();
                }
            }
        }
        let what = match path {
            Some(p) => p,
            None => py::prefix(&cmd, 80),
        };
        py::strip(&format!("{} {what}", u.tool)).to_string()
    }
}

pub(super) fn is_falsy(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Object(m) => m.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::String(s) => s.is_empty(),
        Value::Number(n) => n.as_f64() == Some(0.0),
    }
}

pub(super) fn one_line(text: &str, n: usize) -> String {
    let x = py::split_ws(text).collect::<Vec<_>>().join(" ");
    if py::len(&x) <= n {
        x
    } else {
        format!("{}…", py::prefix(&x, n - 1))
    }
}

// ------------------------------------------------------------ the selection

/// The lines around those holding most of the task's word weight (at least
/// half of the best line's); gaps marked with an ellipsis.
pub(super) fn trim<'t>(lines: &[&'t str], idf: &[(u32, f64)], lex: &mut Lex) -> Vec<&'t str> {
    trim_by_weight(lines, |line| {
        let ts = lex.terms(strip_brief_lineno(line));
        idf.iter().filter(|(w, _)| has(&ts, *w)).map(|x| x.1).sum()
    })
}

pub(super) fn trim_qlex<'t>(lines: &[&'t str], idf: &[(u32, f64)], lex: &mut QueryLex<'_>) -> Vec<&'t str> {
    trim_by_weight(lines, |line| {
        let ts = lex.terms(strip_brief_lineno(line));
        idf.iter().filter(|(w, _)| has(&ts, *w)).map(|x| x.1).sum()
    })
}

pub(super) fn trim_by_weight<'t>(lines: &[&'t str], mut weight_of: impl FnMut(&str) -> f64) -> Vec<&'t str> {
    let weight: Vec<f64> = lines.iter().map(|line| weight_of(line)).collect();
    let top = weight.iter().copied().fold(0.0, f64::max);
    if top <= 0.0 {
        return lines[..LONG.min(lines.len())].to_vec();
    }
    let mut hit: Vec<usize> = (0..lines.len()).filter(|&k| weight[k] >= 0.5 * top).collect();
    if hit.len() > LONG {
        let mut order: Vec<usize> = (0..lines.len()).collect();
        order.sort_by(|&a, &b| weight[b].total_cmp(&weight[a]).then(a.cmp(&b)));
        hit = order.into_iter().take(LONG / 2).collect();
        hit.sort_unstable();
    }
    let mut keep: Vec<usize> =
        hit.iter().flat_map(|&k| k.saturating_sub(AROUND)..(k + AROUND + 1).min(lines.len())).collect();
    keep.sort_unstable();
    keep.dedup();
    let mut out = vec![];
    let mut prev: Option<usize> = None;
    for j in keep {
        if prev.is_some_and(|p| j != p + 1) {
            out.push("…");
        }
        out.push(lines[j]);
        prev = Some(j);
    }
    out
}
