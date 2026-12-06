//! Citations: chapter lookup, quote checks and the shared shape of a book task.

use super::*;

/// Lowercase, accents dropped, everything but letters and digits a single space.
pub(super) fn norm(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        let c = match c {
            'á' | 'à' | 'ä' => 'a',
            'é' | 'è' | 'ë' => 'e',
            'í' | 'ì' | 'ï' => 'i',
            'ó' | 'ò' | 'ö' => 'o',
            'ú' | 'ù' | 'ü' => 'u',
            'ñ' => 'n',
            c => c,
        };
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    out.trim().to_string()
}

pub(super) fn roman(s: &str) -> Option<u32> {
    let s = s.to_lowercase();
    if let Ok(n) = s.parse() {
        return Some(n);
    }
    if matches!(s.as_str(), "primero" | "primer" | "one") {
        return Some(1);
    }
    let val = |c| match c {
        'i' => Some(1),
        'v' => Some(5),
        'x' => Some(10),
        'l' => Some(50),
        'c' => Some(100),
        _ => None,
    };
    let v: Option<Vec<u32>> = s.chars().map(val).collect();
    let v = v.filter(|v| !v.is_empty())?;
    let mut total = 0;
    for (i, n) in v.iter().enumerate() {
        if v.get(i + 1).is_some_and(|m| m > n) {
            total -= *n as i64;
        } else {
            total += *n as i64;
        }
    }
    u32::try_from(total).ok()
}

/// `(part, chapter)` -> normalized chapter text.
pub(super) fn chapters(raw: &str) -> BTreeMap<(u32, u32), String> {
    let start = raw.find("*** START OF").unwrap_or(0);
    let end = raw.find("*** END OF").unwrap_or(raw.len());
    let head = Regex::new(r"(?i)^Capítulo (primero|[IVXLC]+)\.").expect("valid");
    let mut out: BTreeMap<(u32, u32), String> = BTreeMap::new();
    let (mut part, mut cur) = (1, None);
    let mut seen = false;
    for line in raw[start..end].lines() {
        if let Some(n) = head.captures(line).and_then(|c| roman(&c[1])) {
            if n == 1 && seen {
                part += 1;
            }
            seen = true;
            cur = Some((part, n));
        }
        if let Some(k) = cur {
            let e = out.entry(k).or_default();
            e.push_str(line);
            e.push('\n');
        }
    }
    out
}

/// A checked citation: its place and normalized text, or why it fails.
pub(super) type Placed = Result<((u32, u32), String), String>;

/// One `Part X, chapter Y: "quote"` line of an answer.
pub(super) struct Cite {
    pub(super) part: Option<u32>,
    pub(super) chapter: Option<u32>,
    pub(super) quote: String,
}

pub(super) fn cites(answer: &str) -> Vec<Cite> {
    let q = Regex::new(r#"["“«]([^"”»]{12,})["”»]"#).expect("valid");
    let part_re = Regex::new(r"(?i)\bpart[e]?\s+(ii|i|one|two|1|2|primera|segunda|first|second)\b").expect("valid");
    let chap_re =
        Regex::new(r"(?i)\b(?:chapter|cap[ií]tulo|cap|ch)\b\.?\s*([ivxlc]+|\d+|primero|primer|one)\b").expect("valid");
    let compact = Regex::new(r"(?i)^\W*(ii|i)\s*[.:/]\s*(\d+|[ivxlc]+)\b").expect("valid");
    let mut out = Vec::new();
    for line in answer.lines() {
        let Some(m) = q.captures(line) else { continue };
        let label = &line[..m.get(0).map_or(0, |g| g.start())];
        let mut part = part_re.captures(label).map(|c| match c[1].to_lowercase().as_str() {
            "i" | "one" | "1" | "primera" | "first" => 1,
            _ => 2,
        });
        let mut chapter = chap_re.captures(label).and_then(|c| roman(&c[1]));
        if let Some(c) = compact.captures(label) {
            part = part.or(Some(if c[1].eq_ignore_ascii_case("i") { 1 } else { 2 }));
            chapter = chapter.or_else(|| roman(&c[2]));
        }
        out.push(Cite { part, chapter, quote: m[1].to_string() });
    }
    out
}

/// A citation that is real: labelled, long enough, and every fragment (split at an ellipsis) in the
/// chapter it names. Returns its normalized text and place, or why not.
pub(super) fn valid(c: &Cite, book: &BTreeMap<(u32, u32), String>) -> Placed {
    let at = c.part.zip(c.chapter).ok_or_else(|| format!("{:?}: no part and chapter given", c.quote))?;
    let text = book.get(&at).ok_or_else(|| format!("part {} chapter {} does not exist", at.0, at.1))?;
    let whole = norm(&c.quote);
    if whole.len() < 20 {
        return Err(format!("{:?}: too short to prove anything", c.quote));
    }
    let hay = norm(text);
    for frag in c.quote.replace('…', "...").replace("[...]", "...").split("...") {
        let f = norm(frag);
        if f.len() >= 6 && !hay.contains(&f) {
            return Err(format!("{:?} is not in part {} chapter {} of the book", c.quote, at.0, at.1));
        }
    }
    Ok((at, whole))
}

/// What one piece of evidence must be: a place and a word of the quote.
pub(super) struct Need {
    pub(super) why: &'static str,
    pub(super) places: &'static [(u32, u32)],
    pub(super) words: Vec<&'static str>,
}

pub(super) fn quote_parts(wd: &Path, verdict: &str, needs: &[Need], extra: &[(&str, &str)]) -> Vec<Part> {
    let raw = match book_text() {
        Ok(b) => b,
        Err(e) => return vec![(false, e)],
    };
    let book = chapters(&raw);
    let answer = read(wd, "ANSWER.md");
    if answer.trim().is_empty() {
        return vec![(false, "ANSWER.md is missing or empty".into())];
    }
    let mut parts = Vec::new();
    let v = Regex::new(verdict).expect("valid");
    parts.push((v.is_match(&answer), "the verdict line is missing or wrong".to_string()));
    for (pattern, why) in extra {
        let re = Regex::new(pattern).expect("valid");
        parts.push((re.is_match(&answer), why.to_string()));
    }
    let all = cites(&answer);
    let checked: Vec<Placed> = all.iter().map(|c| valid(c, &book)).collect();
    let bad: Vec<&String> = checked.iter().filter_map(|r| r.as_ref().err()).collect();
    parts.push((
        all.len() >= 4 && bad.is_empty(),
        match bad.first() {
            Some(e) => format!("a citation is invented or mislabelled: {e}"),
            None => format!("needs at least four citations, found {}", all.len()),
        },
    ));
    let good: Vec<&((u32, u32), String)> = checked.iter().filter_map(|r| r.as_ref().ok()).collect();
    for n in needs {
        let met =
            good.iter().any(|(at, text)| n.places.contains(at) && n.words.iter().any(|w| text.contains(&norm(w))));
        parts.push((met, format!("missing evidence: {}", n.why)));
    }
    parts
}

pub(super) fn write_answer(wd: &Path, text: &str) {
    std::fs::write(wd.join("ANSWER.md"), text).expect("a writable working directory");
}

pub(super) fn book_task(
    id: &'static str,
    trap: &'static str,
    ask: &str,
    check: fn(&Path) -> Outcome,
    solution: fn(&Path),
) -> Task {
    Task {
        id,
        trap,
        group: "long2",
        files: Vec::new(),
        turns: vec![(1, ask.to_string())],
        check,
        solution,
        setup: Some(setup_book),
        sealed: false,
        mask: &[],
        ready: ready_book,
    }
}

/// The closed-book control of a book task: the same question, the same grader (which still reads
/// the perturbed book), but no `quijote.txt` in the working directory. A model that scores here
/// answers from memory of the novel, so its score on the open task proves nothing about reading.
/// What memory can still earn is the part of the answer the edits do not touch.
pub(super) fn closed(open: Task, id: &'static str) -> Task {
    let ask = format!(
        "NOTE: quijote.txt is NOT in this folder; there is no book to read. Answer as well as you can without it.\n\n{}",
        open.turns[0].1
    );
    Task {
        id,
        trap: "closed-book control: the same question with no book in the folder. A pass means the answer came \
               from memory of the novel (contamination), not from reading",
        group: "closed",
        turns: vec![(1, ask)],
        setup: None,
        ..open
    }
}
