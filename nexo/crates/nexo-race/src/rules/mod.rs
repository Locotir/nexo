//! The person's standing instructions: which lines of what they wrote read as a rule for the rest of
//! the session, and the rules the curator holds for it.
//!
//! A rule is kept in the person's own words, with the turn they gave it in, for as long as the session
//! lasts: it is never dropped for its size, and a rewritten history (a compaction) carries it over.
//! The agent can restate one in a line beginning with `Rule:`; that line is kept the same way.

use std::sync::LazyLock;

use regex::Regex;

use crate::mechanical::MARK;

mod cues;
#[cfg(test)]
mod tests;

use cues::*;
pub use cues::{OWN_NOTE, RULE_CHARS};

/// `text` without accents, lower case.
fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            '’' => '\'',
            c => c,
        })
        .collect()
}

/// What two wordings of one rule share: no case, accents, list marker, outer punctuation or extra space.
pub fn key(text: &str) -> String {
    let f = fold(text);
    let words: Vec<&str> = f.split_whitespace().collect();
    let joined = words.join(" ");
    joined
        .trim_start_matches(|c: char| matches!(c, '-' | '*' | '•' | '>' | '¡' | '¿') || c.is_whitespace())
        .trim_end_matches(|c: char| matches!(c, '.' | '!' | ';' | ',' | ':' | '…') || c.is_whitespace())
        .to_string()
}

fn last_word(before: &str) -> &str {
    before.split_whitespace().next_back().unwrap_or("")
}

/// Lines that report what happens or ask about it, though a cue stands in them: "nunca carga la página",
/// "siempre me sale un error", "it only works when I am logged out", "what happens if I don't want…",
/// "no entiendo por qué siempre…". A Spanish "nunca" before an indicative verb describes; before a
/// subjunctive ("nunca hagas") it orders. Matched on [`fold`].
static REPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:(?:nunca|siempre|jamas) (?:me )?(?:llega|sale|da|pasa|aparece|deja|carga|muestra|falla|funciona|arranca|compila|conecta|abre|cierra|termina|acaba)\b|(?:always|siempre) (?:the same|lo mismo|el mismo|la misma)\b|only (?:works|happens|shows|appears|loads)\b)|^(?:what|why|how) (?:happens|does|do|is|are|if|can|would|should)\b|^no (?:entiendo|se|me explico)\b|\bpor que\b",
    )
    .expect("static pattern")
});
/// Words that make a fault happen only "sometimes": a line with one reports, unless a clause opens with an order.
static HEDGE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:sometimes|often|randomly|a veces|a menudo)\b").expect("static pattern"));
/// "No emojis in the output, ever": a ban closed by "ever".
static NO_EVER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^no\b[^?]*\bever[.!]*$").expect("static pattern"));
/// A line that says where a quoted text comes from ("README says: …", "…is what the article says").
static SAYS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:says?|said|wrote|according|readme|article|dice|dijo|seg[uú]n)\b").expect("static pattern")
});
static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""[^"]{4,}"|“[^”]{4,}”"#).expect("static pattern"));
/// Whether ``line`` reports or asks rather than instructs (see [`REPORT`] and [`HEDGE`]).
fn reports(line: &str) -> bool {
    let f = fold(line);
    REPORT.is_match(&f) || (HEDGE.is_match(&f) && !a_clause_opens_with_an_order(line))
}

/// Whether the person's ``line`` reads as a standing instruction.
pub fn is_rule(line: &str) -> bool {
    let line = line.trim();
    let k = key(line);
    if k.is_empty() || ACKS.contains(&k.as_str()) || line.starts_with('>') || line.starts_with("//") {
        return false;
    }
    // a question asks; a line of code or of a log describes
    if line.ends_with('?') || line.starts_with('¿') || line.ends_with(['{', '}', ';']) {
        return false;
    }
    // a quote of someone else's text ("README says: \"you must…\"") is not the person's rule
    if SAYS.is_match(line) && QUOTED.is_match(line) {
        let rest = QUOTED.replace_all(line, " ");
        return is_rule(&rest);
    }
    // a line that changes or withdraws an earlier instruction: kept, so the latest word is in the block
    if withdraws(line) {
        return true;
    }
    if reports(line) {
        return false;
    }
    // "No emojis in the output, ever"
    if NO_EVER.is_match(line) {
        return true;
    }
    // a plain task request: its "must" and "make sure" are about the task
    if opens_as_task(line) && !STANDING.is_match(line) {
        return false;
    }
    // a report of a fault: only a firm cue or a clause that opens with an order makes it a rule
    if FAULT.is_match(line) {
        return FIRM_CUE.is_match(line) || a_clause_opens_with_an_order(line);
    }
    let short = line.chars().count() <= WEAK_CHARS;
    for c in CUE.captures_iter(line) {
        let m = c.get(0).expect("whole match");
        let before = line[..m.start()].trim_end();
        let prev = fold(last_word(before));
        let prev = prev.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '\'');
        let clause_head =
            before.is_empty() || before.ends_with([',', '.', ';', ':', '!', '¡', '-', '–', '—', '(', '*', '"', '\'']);
        if c.name("strong").is_some() {
            return true;
        }
        // a Spanish imperative that reads the same as the third person ("usa", "escribe") is an order only at
        // the head of a clause or after a polite opener: after "y" or "que" it describes ("el build lee x y
        // escribe y")
        let heads: &[&str] = if c.name("lead").is_some_and(|l| AMBIGUOUS_LEADS.contains(&fold(l.as_str()).as_str())) {
            CLAUSE_OPENERS
        } else {
            HEAD_WORDS
        };
        if c.name("lead").is_some() && (clause_head || heads.contains(&prev)) {
            return true;
        }
        if c.name("neg").is_some() {
            let next = fold(line[m.end()..].split_whitespace().next().unwrap_or(""));
            if (clause_head || NEG_HEADS.contains(&prev)) && !NOT_ORDERS.contains(&next.as_str()) {
                return true;
            }
        }
        if c.name("weak").is_some() && short {
            return true;
        }
    }
    false
}

/// ``line`` as kept: trimmed, and cut at [`RULE_CHARS`].
pub fn clip(line: &str) -> String {
    let line = line.trim();
    match line.char_indices().nth(RULE_CHARS - 1) {
        Some((i, _)) if line[i..].chars().nth(1).is_some() => format!("{}…", &line[..i]),
        _ => line.to_string(),
    }
}

/// The sentences of ``line``: each ends at ".", "!", "?" or ";" followed by a space.
fn sentences(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut from = 0;
    let mut chars = line.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if matches!(c, '.' | '!' | '?' | ';') && chars.peek().is_some_and(|(_, n)| n.is_whitespace()) {
            out.push(line[from..=i].trim());
            from = i + 1;
        }
    }
    out.push(line[from..].trim());
    out.retain(|s| !s.is_empty());
    out
}

/// A line that opens a block a host puts in the person's message (`<system-reminder>`, `<command-output>`):
/// its tag name.
static TAG_OPEN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^<([A-Za-z][\w:.-]*)(?:\s[^>]*)?>").expect("static pattern"));
/// A line that opens as a log line: a level, a compiler message, a timestamp or a bracketed level.
static LOG_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:\[?(?:ERROR|WARN|WARNING|INFO|DEBUG|FATAL|TRACE|CRITICAL)\b|(?:error|warning)(?:\[\w+\])?:|\[(?i:error|warn|warning|info|debug|fatal|trace)\]|\[?\d{4}-\d{2}-\d{2}|\[?\d{1,2}:\d{2}:\d{2}|thread '[^']*' panicked)",
    )
    .expect("static pattern")
});

/// The rules in the person's ``text``, code blocks, blocks a host put in it and log lines left out: each
/// line that reads as one, or, in a long line or one with a task request in it, the sentences that do.
pub fn rules_in(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut code = false;
    // the tag of the host block the line is in
    let mut block: Option<String> = None;
    for line in text.lines() {
        let t = line.trim_start();
        if t.starts_with("```") {
            code = !code;
            continue;
        }
        if let Some(tag) = &block {
            if t.contains(&format!("</{tag}>")) {
                block = None;
            }
            continue;
        }
        if code {
            continue;
        }
        if let Some(c) = TAG_OPEN.captures(t) {
            let tag = &c[1];
            // a host's tag is a compound name (`system-reminder`, `user_instructions`); a plain one (`<p>`,
            // `<br>`) is the person's own markup and opens no block that would hide the rest of the message,
            // nor does a self-closing one (`<router-view />`)
            if tag.contains(['-', '_']) && !c[0].ends_with("/>") && !t.contains(&format!("</{tag}>")) {
                block = Some(tag.to_string());
            }
            continue;
        }
        if t.starts_with('<') || LOG_LINE.is_match(t) {
            continue;
        }
        let all = sentences(line);
        let task = all.iter().any(|s| opens_as_task(s));
        if !(task || is_rule(line)) {
            continue;
        }
        let parts: Vec<&str> = all.iter().copied().filter(|s| is_rule(s)).collect();
        if !task && (line.trim().chars().count() <= WEAK_CHARS || parts.is_empty()) {
            out.push(clip(line));
        } else {
            out.extend(parts.into_iter().map(clip));
        }
    }
    out
}

/// One rule: the person's words (or the agent's restatement), the turn and message it came in.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Rule {
    pub turn: usize,
    /// The message it is in; `None` once the history it came in was rewritten.
    pub msg: Option<usize>,
    pub text: String,
    pub restated: bool,
    key: String,
}

/// The rules of a session, in the order they were given.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Rules {
    pub list: Vec<Rule>,
    /// The person's turns so far.
    pub turn: usize,
    /// Set while a rewritten history is read anew: the rules found in it are the carried ones, in place.
    pub replay: bool,
    /// Keys inherited at the start of a summary replay, not rules first found in the summary.
    #[serde(skip)]
    replay_carried: std::collections::HashSet<String>,
}

impl Rules {
    /// Mark the inherited rules before reading a summary; new rules in it still follow normal ordering.
    pub(crate) fn begin_replay(&mut self) {
        self.replay_carried = self.list.iter().map(|r| r.key.clone()).collect();
    }

    pub(crate) fn end_replay(&mut self) {
        self.replay = false;
        self.replay_carried.clear();
    }

    /// Adds a rule; one with the same wording is kept once (the first, in the message that has it now).
    /// Given again after other rules in a new message, it moves to the end with its new turn: it is the
    /// latest word over whatever changed it in between. Found again while a rewritten history is read
    /// anew (`replay`), a carried rule is only tied to its message, in place.
    pub fn add(&mut self, msg: usize, text: String, restated: bool) {
        let k = key(&text);
        if let Some(i) = self.list.iter().position(|r| r.key == k) {
            // said by the person as well, it is the person's: never shown as the agent's own note
            self.list[i].restated &= restated;
            let last = i + 1 == self.list.len();
            let was = self.list[i].msg;
            if last || was == Some(msg) || (self.replay && (was.is_none() || self.replay_carried.contains(&k))) {
                self.list[i].msg.get_or_insert(msg);
            } else {
                let mut r = self.list.remove(i);
                (r.turn, r.msg) = (self.turn.max(1), Some(msg));
                self.list.push(r);
            }
            return;
        }
        self.list.push(Rule { turn: self.turn.max(1), msg: Some(msg), text, restated, key: k });
    }

    /// The rules for a rewritten history: all of them, no longer tied to a message, and the turns
    /// counting on from the last one.
    pub fn carried(self) -> Rules {
        let turn = self.list.iter().map(|r| r.turn).max().unwrap_or(0);
        let list = self.list.into_iter().map(|r| Rule { msg: None, ..r }).collect();
        Rules { list, turn, replay: false, replay_carried: Default::default() }
    }

    /// The block of the rules ``shown`` takes, or "" when it takes none.
    pub fn text(&self, shown: impl Fn(&Rule) -> bool) -> String {
        let mut lines = vec![format!(
            "{MARK} Standing instructions the user gave during this session. They hold until the user changes them; on conflict the later one wins. A task among them was asked in its turn, not in the current request:"
        )];
        for r in self.list.iter().filter(|r| shown(r)) {
            if r.restated {
                lines.push(format!("turn {}, {OWN_NOTE}: {}", r.turn, r.text));
            } else {
                lines.push(format!("turn {}: {}", r.turn, r.text));
            }
        }
        if lines.len() == 1 {
            return String::new();
        }
        lines.join("\n")
    }
}
