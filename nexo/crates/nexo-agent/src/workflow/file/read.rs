//! Reading and checking the TOML of a workflow, with every problem at once.

use super::*;

/// Collects problems with the line of the place they are about.
pub(super) struct Problems<'a> {
    raw: &'a str,
    list: Vec<Problem>,
}

impl Problems<'_> {
    fn line(&self, at: Option<Range<usize>>) -> Option<usize> {
        let start = at?.start.min(self.raw.len());
        Some(self.raw.get(..start)?.matches('\n').count() + 1)
    }

    fn add(&mut self, at: Option<Range<usize>>, text: impl Into<String>) {
        let line = self.line(at);
        self.list.push(Problem { line, text: text.into() });
    }
}

/// `[a-z0-9_-]{1,32}`.
pub fn valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// A key's value as text, or a problem saying what it should be.
pub(super) fn text_of(p: &mut Problems, t: &Table, key: &str) -> Option<String> {
    let (k, item) = t.get_key_value(key)?;
    match item.as_str() {
        Some(s) => Some(s.to_string()),
        None => {
            p.add(k.span(), format!("`{key}` must be text in quotes"));
            None
        }
    }
}

/// Text for a person that has no control character (an escape sequence could overwrite what the question shows),
/// and at most `max` characters when a limit is given.
pub(super) fn plain_text(p: &mut Problems, t: &Table, key: &str, what: &str, max: Option<usize>) -> Option<String> {
    let s = text_of(p, t, key)?;
    let at = t.get_key_value(key).and_then(|(k, _)| k.span());
    if s.chars().any(char::is_control) {
        p.add(at, format!("{what} has a control character; use plain text"));
        return None;
    }
    if let Some(max) = max.filter(|m| s.chars().count() > *m) {
        p.add(at, format!("{what} is {} characters; the most is {max}", s.chars().count()));
        return None;
    }
    Some(s)
}

/// A key's value as a whole number within `min..=max`, or a problem.
pub(super) fn number_of(p: &mut Problems, t: &Table, key: &str, min: i64, max: Option<i64>, what: &str) -> Option<i64> {
    let (k, item) = t.get_key_value(key)?;
    let Some(n) = item.as_integer() else {
        p.add(k.span(), format!("`{key}` must be a whole number"));
        return None;
    };
    if n < min {
        p.add(k.span(), format!("`{key}` is {n}; {what}"));
        return None;
    }
    if let Some(max) = max.filter(|m| n > *m) {
        p.add(k.span(), format!("`{key}` is {n}; the most is {max}"));
        return None;
    }
    Some(n)
}

pub(super) fn unknown_keys(p: &mut Problems, t: &Table, allowed: &[&str], place: &str) {
    for (k, _) in t.iter() {
        if !allowed.contains(&k) {
            let at = t.get_key_value(k).and_then(|(key, _)| key.span());
            p.add(at, format!("unknown key `{k}` {place}; the keys are: {}", allowed.join(", ")));
        }
    }
}

/// Reads and checks `raw`. `name` is the file's name without `.toml` (`inline` for one the model wrote).
pub fn parse(name: &str, raw: &str) -> Result<Workflow, Vec<Problem>> {
    let mut p = Problems { raw, list: Vec::new() };
    if raw.len() > MAX_FILE {
        p.add(None, format!("the workflow is {} KiB; the most is {} KiB", raw.len() / 1024, MAX_FILE / 1024));
        return Err(p.list);
    }
    let doc = match Document::parse(raw) {
        Ok(d) => d,
        Err(e) => {
            p.add(e.span(), format!("not valid TOML: {}", e.message()));
            return Err(p.list);
        }
    };
    let root = doc.as_table();
    unknown_keys(&mut p, root, ROOT_KEYS, "in the workflow");
    let description =
        plain_text(&mut p, root, "description", "`description`", Some(MAX_DESCRIPTION)).unwrap_or_default();
    let max_parallel = number_of(&mut p, root, "max_parallel", 1, Some(MAX_PARALLEL as i64), "it must be at least 1")
        .map_or(DEFAULT_PARALLEL, |n| n as usize);
    let max_agents = number_of(&mut p, root, "max_agents", 1, Some(MAX_AGENTS as i64), "it must be at least 1")
        .map_or(DEFAULT_AGENTS, |n| n as usize);
    let max_tokens = number_of(&mut p, root, "max_tokens", 1, None, "0 would stop the run before it starts")
        .map_or(DEFAULT_TOKENS, |n| n as u64);

    let mut phases: Vec<Phase> = Vec::new();
    match root.get_key_value("phase") {
        None => p.add(None, "the workflow has no phase; add one with `[[phase]]`"),
        Some((k, item)) => match item.as_array_of_tables() {
            None => p.add(k.span(), "write each phase as `[[phase]]`"),
            Some(list) => {
                for t in list.iter() {
                    phases.push(read_phase(&mut p, t, phases.len() + 1));
                }
            }
        },
    }
    check_links(&mut p, &phases);

    let wf = Workflow { name: name.to_string(), description, max_parallel, max_agents, max_tokens, phases };
    let plan = wf.plan();
    if plan.certain > wf.max_agents {
        p.add(
            None,
            format!(
                "the steps without `each` start {} sub-agents at least, and max_agents is {}",
                plan.certain, wf.max_agents
            ),
        );
    }
    if p.list.is_empty() {
        Ok(wf)
    } else {
        Err(p.list)
    }
}

pub(super) fn read_phase(p: &mut Problems, t: &Table, number: usize) -> Phase {
    unknown_keys(p, t, PHASE_KEYS, "in a phase");
    let title = plain_text(p, t, "title", "`title`", Some(MAX_TITLE))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("Phase {number}"));
    let mut steps = Vec::new();
    match t.get_key_value("step") {
        None => p.add(t.span(), format!("phase \"{title}\" has no step; add one with `[[phase.step]]`")),
        Some((k, item)) => match item.as_array_of_tables() {
            None => p.add(k.span(), "write each step as `[[phase.step]]`"),
            Some(list) if list.is_empty() => p.add(k.span(), format!("phase \"{title}\" has no step")),
            Some(list) => {
                for s in list.iter() {
                    if let Some(step) = read_step(p, s) {
                        steps.push(step);
                    }
                }
            }
        },
    }
    Phase { title, steps }
}

pub(super) fn read_step(p: &mut Problems, t: &Table) -> Option<Step> {
    unknown_keys(p, t, STEP_KEYS, "in a step");
    let line = p.line(t.span());
    let id = text_of(p, t, "id");
    match id.as_deref() {
        None if t.get("id").is_none() => p.add(t.span(), "a step has no `id`"),
        Some("") => p.add(t.get_key_value("id").and_then(|(k, _)| k.span()), "a step has an empty `id`"),
        Some(i) if !valid_id(i) => p.add(
            t.get_key_value("id").and_then(|(k, _)| k.span()),
            format!("`id` \"{}\" is not allowed; use 1 to 32 characters of a-z, 0-9, - and _", i.escape_debug()),
        ),
        _ => {}
    }
    let named = id.as_deref().map_or_else(|| "?".to_string(), |i| i.escape_debug().to_string());
    let prompt = text_of(p, t, "prompt");
    match prompt.as_deref() {
        None if t.get("prompt").is_none() => p.add(t.span(), format!("step `{named}` has no `prompt`")),
        Some(s) if s.trim().is_empty() => p.add(
            t.get_key_value("prompt").and_then(|(k, _)| k.span()),
            format!("step `{named}` has an empty `prompt`"),
        ),
        Some(s) if s.len() > MAX_PROMPT => p.add(
            t.get_key_value("prompt").and_then(|(k, _)| k.span()),
            format!("the prompt of step `{named}` is {} KiB; the most is {} KiB", s.len() / 1024, MAX_PROMPT / 1024),
        ),
        _ => {}
    }
    let list = match text_of(p, t, "returns") {
        None => false,
        Some(r) if r == "list" => true,
        Some(r) => {
            p.add(
                t.get_key_value("returns").and_then(|(k, _)| k.span()),
                format!("`returns` is \"{r}\"; only \"list\" is known"),
            );
            false
        }
    };
    let agent = plain_text(p, t, "agent", "`agent`", None).filter(|s| !s.trim().is_empty());
    let model = plain_text(p, t, "model", "`model`", None).filter(|s| !s.trim().is_empty());
    let each = text_of(p, t, "each");
    let votes = number_of(p, t, "votes", 1, Some(MAX_VOTES as i64), "it must be at least 1").map_or(1, |n| n as usize);
    let answers = read_answers(p, t, &named, votes);
    let (id, prompt) = (id?, prompt?);
    // kept even with problems of its own: the other steps are still checked against it
    Some(Step { id, agent, model, prompt, list, each, votes, answers, line })
}

/// What an answer and a report are compared as: lower case, from the first letter or digit on. The runner reads a
/// report with it, and the file is checked with it, so an entry that could never match is refused at load.
pub(in crate::workflow) fn answer_key(s: &str) -> String {
    s.trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase()
}

/// `answers = ["REAL", "NOT REAL"]`: 2 to 5 entries of 1 to 24 characters, only for a step with `votes` above 1.
pub(super) fn read_answers(p: &mut Problems, t: &Table, named: &str, votes: usize) -> Vec<String> {
    let Some((k, item)) = t.get_key_value("answers") else { return Vec::new() };
    let at = k.span();
    let Some(list) = item.as_array() else {
        p.add(at.clone(), format!("step `{named}`: `answers` must be a list of text, like [\"REAL\", \"NOT REAL\"]"));
        return Vec::new();
    };
    let entries: Option<Vec<String>> = list.iter().map(|v| v.as_str().map(str::to_string)).collect();
    let Some(entries) = entries else {
        p.add(at.clone(), format!("step `{named}`: every entry of `answers` must be text in quotes"));
        return Vec::new();
    };
    let mut ok = true;
    if votes < 2 {
        p.add(at.clone(), format!("step `{named}`: `answers` needs `votes` above 1, since it counts the copies"));
        ok = false;
    }
    if !(MIN_ANSWERS..=MAX_ANSWERS).contains(&entries.len()) {
        p.add(
            at.clone(),
            format!("step `{named}`: `answers` has {} entries; use {MIN_ANSWERS} to {MAX_ANSWERS}", entries.len()),
        );
        ok = false;
    }
    for e in &entries {
        if e.chars().any(char::is_control) {
            p.add(at.clone(), format!("step `{named}`: an entry of `answers` has a control character"));
            ok = false;
        } else if e.is_empty() || e.chars().count() > MAX_ANSWER {
            p.add(
                at.clone(),
                format!(
                    "step `{named}`: the entry \"{e}\" of `answers` has {} characters; use 1 to {MAX_ANSWER}",
                    e.chars().count()
                ),
            );
            ok = false;
        } else if answer_key(e).is_empty() {
            p.add(
                at.clone(),
                format!("step `{named}`: the entry \"{e}\" of `answers` has no letter or digit, so no report can begin with it"),
            );
            ok = false;
        }
    }
    // case and the characters before the first letter or digit do not tell two answers apart when a report is read
    let mut keys: Vec<(String, &String)> = Vec::new();
    for e in &entries {
        let key = answer_key(e);
        if key.is_empty() {
            continue;
        }
        if let Some((_, first)) = keys.iter().find(|(k, _)| *k == key) {
            p.add(
                at.clone(),
                format!(
                    "step `{named}`: the entries \"{first}\" and \"{e}\" of `answers` read the same; keep one of them"
                ),
            );
            ok = false;
        } else {
            keys.push((key, e));
        }
    }
    if ok {
        entries
    } else {
        Vec::new()
    }
}

/// The checks that look across steps: duplicate ids, `each`, and the placeholders of every prompt.
pub(super) fn check_links(p: &mut Problems, phases: &[Phase]) {
    let mut seen: HashMap<&str, usize> = HashMap::new();
    for (i, s) in phases.iter().enumerate().flat_map(|(i, ph)| ph.steps.iter().map(move |s| (i, s))) {
        if seen.insert(s.id.as_str(), i).is_some() {
            p.list.push(Problem {
                line: s.line,
                text: format!("two steps are called `{}`; ids must be different", s.id),
            });
        }
    }
    for (i, phase) in phases.iter().enumerate() {
        for s in &phase.steps {
            let at = |text: String| Problem { line: s.line, text };
            if let Some(e) = &s.each {
                match phases[..i].iter().flat_map(|ph| &ph.steps).find(|o| o.id == *e) {
                    None => p.list.push(at(format!(
                        "step `{}`: `each` names `{e}`, which is not a step of an earlier phase",
                        s.id
                    ))),
                    Some(o) if !o.list => p.list.push(at(format!(
                        "step `{}`: `each` names `{e}`, which does not say `returns = \"list\"`",
                        s.id
                    ))),
                    Some(_) => {}
                }
            }
            match pieces(&s.prompt) {
                Err(why) => p.list.push(at(format!("step `{}`: {why}", s.id))),
                Ok(parts) => {
                    for part in parts {
                        match part {
                            Piece::Item if s.each.is_none() => {
                                p.list.push(at(format!("step `{}`: `{{{{item}}}}` needs `each` on the step", s.id)))
                            }
                            Piece::Report(id) => {
                                let earlier = phases[..i].iter().flat_map(|ph| &ph.steps).any(|o| o.id == id);
                                if !earlier {
                                    let why = if seen.contains_key(id) {
                                        "is not in an earlier phase"
                                    } else {
                                        "is not a step"
                                    };
                                    p.list.push(at(format!("step `{}`: `{{{{steps.{id}.report}}}}` {why}", s.id)));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}
