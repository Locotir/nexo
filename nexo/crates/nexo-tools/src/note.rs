//! `note`: what the model wants kept when older messages leave the context. One line per item,
//! beginning with `Finding:` (a fact a result settled), `Plan:` (what is left) or `Rule:` (an
//! instruction the user gave that holds for the session). The tool changes nothing: the context
//! policy that keeps notes (the curator) reads the call itself, so the lines outlive their message.
//! With `scope` `global` or `project`, its `Rule:` lines are also saved for later sessions: to the
//! person's `~/.nexo/prompt.md` or to the project's instructions file, dated, under `## Remembered by nexo`.

mod compact;

use async_trait::async_trait;
use nexo_core::compat::{Replaced, Saved};
use nexo_core::{Compact, Tool, ToolContext, ToolDisplay, ToolKind, ToolOutput, ToolSpec};
use serde_json::{json, Value};

/// Characters of one call at most.
pub const MAX_CHARS: usize = 4000;

/// Characters of one saved rule at most: a line, not a paragraph.
pub const MAX_RULE: usize = 200;

/// The end of the result when a rule was saved for later sessions.
pub const SAVED_TAIL: &str =
    ". This is for later sessions and the person sees it on screen: no reply about it is needed, go on.";

/// What the model is told after the line the file already has: the choice is its own, it knows the two facts.
const NEAR_HINT: &str = "if that covers yours there is nothing to do; if yours corrects it, send the rule again with \
                         `replaces` set to that line; if it is another fact, with `anyway` true";

/// Characters of a line of the file shown back in a result at most.
const SHOWN: usize = 240;

/// A line of the person's file as a result may show it: no secret in it, and not longer than `SHOWN`.
fn shown(line: &str) -> String {
    let safe = nexo_core::redact::redact(line);
    match safe.char_indices().nth(SHOWN) {
        Some((at, _)) => format!("{}…", &safe[..at]),
        None => safe.into_owned(),
    }
}

/// A saved line without the date nexo put in front of it (`2026-11-14: `).
fn undated(line: &str) -> &str {
    let b = line.as_bytes();
    let dated = b.len() > 12
        && line.is_char_boundary(12)
        && b[..12].iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b':',
            11 => *c == b' ',
            _ => c.is_ascii_digit(),
        });
    if dated {
        &line[12..]
    } else {
        line
    }
}

pub struct Note;

/// Whether `line` is a note line: an optional list marker, then `Finding:`, `Plan:` or `Rule:`.
pub fn is_note_line(line: &str) -> bool {
    let l = line.trim_start();
    // a list marker is one of - * • followed by a space (so `**Finding**` is bold, not a marker)
    let l = match l.strip_prefix(['-', '*', '•']) {
        Some(r) if r.starts_with([' ', '\t']) => r.trim_start(),
        _ => l,
    };
    let l = l.strip_prefix("**").unwrap_or(l);
    ["Finding:", "Plan:", "Rule:"]
        .iter()
        .any(|p| l.starts_with(p) || l.starts_with(&format!("{}**:", &p[..p.len() - 1])))
}

/// The words of a `Rule:` note line, or None for any other line.
pub fn rule_text(line: &str) -> Option<String> {
    if !is_note_line(line) {
        return None;
    }
    let l = line.trim_start().trim_start_matches(['-', '*', '•']).trim_start();
    let l = l.trim_start_matches("**");
    let l = l.strip_prefix("Rule:**").or_else(|| l.strip_prefix("Rule**:")).or_else(|| l.strip_prefix("Rule:"))?;
    let l = l.trim();
    (!l.is_empty()).then(|| l.to_string())
}

#[async_trait]
impl Tool for Note {
    fn name(&self) -> &str {
        "note"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "note".into(),
            description: "Keep session notes with the first message, one item per line: `Finding: ...` verified fact, \
                          `Plan: ...` remaining work (replaces prior plan), `Rule: ...` stated instruction \
                          (condition: action; keep exceptions, <=200 chars to persist). Send with your next tool \
                          call after a finding or context request; never alone or after your final result. \
                          `global` and `project` persist rules. Correct with `replaces` (old line), remove with \
                          `forget` (no `text`); `anyway` saves a near-repeat."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "text": { "type": "string" },
                    "scope": {
                        "type": "string",
                        "enum": ["session", "project", "global"],
                        "description": "Where `Rule:` lines last: this session (default), this project (AGENTS.md) or all projects (~/.nexo/prompt.md)."
                    },
                    "anyway": { "type": "boolean" },
                    "replaces": { "type": "string" },
                    "forget": { "type": "string" },
                    "compact": { "type": "string", "description": compact::HELP }
                }
            }),
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact {
            description: "Keep lines for the session; send with your next tool call, never alone.",
            params: &[
                ("text", "Lines starting `Finding:`, `Plan:` or `Rule:`"),
                ("scope", "Where `Rule:` lines last"),
                ("anyway", "Save a near-repeat too"),
                ("replaces", "The saved line this rule corrects"),
                ("forget", "A saved line to take out (with `scope`, no `text`)"),
                ("compact", compact::HELP),
            ],
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Other
    }

    fn summary(&self, args: &Value) -> String {
        if args.get("compact").is_some() {
            return "note: compact rules".into();
        }
        let text = args.get("text").and_then(Value::as_str).unwrap_or("");
        if let Some(old) = args.get("forget").and_then(Value::as_str).filter(|_| text.trim().is_empty()) {
            let short: String = old.trim().chars().take(72).collect();
            return format!("note: forget {short}");
        }
        let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
        let short: String = first.chars().take(72).collect();
        if short.len() < first.len() {
            format!("note: {short}…")
        } else {
            format!("note: {short}")
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        if args.get("compact").is_some() {
            return compact::run(&args, ctx).await;
        }
        let text = args.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if let Some(old) = args.get("forget").and_then(Value::as_str).map(str::trim).filter(|o| !o.is_empty()) {
            return forget(old, text, args.get("scope").and_then(Value::as_str).unwrap_or("session"), ctx);
        }
        if text.is_empty() {
            return ToolOutput::error("`text` is required: one line per note, beginning with Finding:, Plan: or Rule:");
        }
        if text.chars().count() > MAX_CHARS {
            return ToolOutput::error(format!(
                "the note is over {MAX_CHARS} characters: keep the facts, not the output they came from"
            ));
        }
        let n = text.lines().filter(|l| is_note_line(l)).count();
        if n == 0 {
            return ToolOutput::error(
                "no line begins with Finding:, Plan: or Rule:; write one line per item with one of those prefixes",
            );
        }
        let other = text.lines().filter(|l| !l.trim().is_empty() && !is_note_line(l)).count();
        let scope = args.get("scope").and_then(Value::as_str).unwrap_or("session");
        let replaces = args.get("replaces").and_then(Value::as_str).map(str::trim).filter(|o| !o.is_empty());
        if replaces.is_some() && (scope == "session" || text.lines().filter_map(rule_text).count() != 1) {
            return ToolOutput::error(
                "`replaces` corrects one saved line: send exactly one `Rule:` line, with `scope` `project` or `global`",
            );
        }
        let (mut replaced, mut unmatched, mut already) = (None, false, false);
        let mut saved = None;
        if scope != "session" {
            let home = nexo_core::compat::foreign_home();
            let Some((file, seed)) =
                nexo_core::compat::rules_file(scope, &ctx.cwd, &nexo_core::paths::config_dir(), home.as_deref())
            else {
                return ToolOutput::error("`scope` is session, project or global");
            };
            let anyway = args.get("anyway").and_then(Value::as_bool).unwrap_or(false);
            let mut fresh = Vec::new();
            let mut refused = Vec::new();
            let mut near = Vec::new();
            for r in text.lines().filter_map(rule_text) {
                if let Some(why) = unfit(&r) {
                    refused.push(why);
                    continue;
                }
                if let Some(old) = replaces {
                    match nexo_core::compat::replace_rule(&file, old, &r) {
                        Ok(Replaced::Done(was)) => {
                            fresh.push(r.split_whitespace().collect::<Vec<_>>().join(" "));
                            replaced = Some(was);
                            continue;
                        }
                        // the file has the right rule already: the named line is not nexo's to take out
                        Ok(Replaced::There) => {
                            already = true;
                            continue;
                        }
                        // no line is named: the rule is saved as any other, and the result says so
                        Ok(Replaced::NoLine) => unmatched = true,
                        Err(e) => return ToolOutput::error(format!("cannot save to {}: {e}", file.display())),
                    }
                }
                match nexo_core::compat::save_rule(&file, seed.as_deref(), &r, anyway) {
                    Ok(Saved::New) => fresh.push(r.split_whitespace().collect::<Vec<_>>().join(" ")),
                    Ok(Saved::There) => {}
                    Ok(Saved::Near(line)) => near.push(line),
                    Err(e) => return ToolOutput::error(format!("cannot save to {}: {e}", file.display())),
                }
            }
            if !refused.is_empty() && fresh.is_empty() && near.is_empty() {
                return ToolOutput::error(format!("not saved: {}", refused.join("; ")));
            }
            saved = Some((fresh, refused, near, file, if scope == "project" { "project" } else { "global" }));
        }
        let mut out = format!("noted {n} line{}", if n == 1 { "" } else { "s" });
        if other > 0 {
            out += &format!(" ({other} without a Finding:/Plan:/Rule: prefix left out)");
        }
        let mut display = ToolDisplay::Plain;
        if let Some((fresh, refused, near, file, scope)) = saved {
            let n = fresh.len();
            match &replaced {
                Some(was) => {
                    out += &format!("; 1 saved rule corrected in {} (it said: \"{}\")", file.display(), shown(was))
                }
                None => out += &format!("; {n} new rule{} saved to {}", if n == 1 { "" } else { "s" }, file.display()),
            }
            if unmatched {
                out += " (no saved line is what `replaces` says, so nothing was replaced)";
            }
            if already {
                out += " (the file already has this rule, so the line `replaces` names was left as it is)";
            }
            if !refused.is_empty() {
                out += &format!(" (not saved: {})", refused.join("; "));
            }
            for line in &near {
                out += &format!(" (the file already says nearly this: \"{}\"; {NEAR_HINT})", shown(line));
            }
            if n > 0 {
                // the model goes on with the task: the card on screen already tells the person. With a
                // near-repeat left to settle it has a choice to make first, so it is not told to go on.
                if near.is_empty() {
                    out += SAVED_TAIL;
                }
                display = ToolDisplay::Remembered {
                    scope: scope.to_string(),
                    items: fresh,
                    path: file.display().to_string(),
                    was: replaced.as_deref().map(|w| shown(undated(w))),
                };
            }
        }
        ToolOutput::ok(out).with_display(display)
    }
}

/// Takes the saved line `old` names out of the scope's file: only a list line nexo saved, by its words.
fn forget(old: &str, text: &str, scope: &str, ctx: &ToolContext) -> ToolOutput {
    if !text.is_empty() {
        return ToolOutput::error("`forget` takes a saved line out and no `text`: send the one or the other");
    }
    let home = nexo_core::compat::foreign_home();
    let file = match scope {
        "project" | "global" => {
            nexo_core::compat::rules_file(scope, &ctx.cwd, &nexo_core::paths::config_dir(), home.as_deref())
        }
        _ => None,
    };
    let Some((file, _)) = file else {
        return ToolOutput::error("`forget` needs `scope` `project` or `global`: where the line was saved");
    };
    match nexo_core::compat::remove_rule(&file, old) {
        Ok(Replaced::Done(was)) => {
            let was = shown(undated(&was));
            ToolOutput::ok(format!("removed from {}: \"{was}\"{SAVED_TAIL}", file.display())).with_display(
                ToolDisplay::Remembered {
                    scope: scope.to_string(),
                    items: Vec::new(),
                    path: file.display().to_string(),
                    was: Some(was),
                },
            )
        }
        Ok(_) => ToolOutput::error(format!(
            "nothing removed: no list line nexo saved in {} is what `forget` says (a line the person wrote, or a quote \
             that fits none or several, is left as it is); quote more of the line's words",
            file.display()
        )),
        Err(e) => ToolOutput::error(format!("cannot change {}: {e}", file.display())),
    }
}

/// Why `rule` must not be saved to a file every later session reads (and a project shares), if so.
fn unfit(rule: &str) -> Option<String> {
    if nexo_core::redact::redact(rule) != rule {
        return Some(
            "the rule looks like it holds a secret (a key, token or password); instruction files are read by every \
             session and may be shared, so say where the secret lives, not what it is"
                .to_string(),
        );
    }
    (rule.chars().count() > MAX_RULE).then(|| {
        format!("too long: keep the exact fact, drop the filler (a rule is one line of at most {MAX_RULE} characters)")
    })
}

#[cfg(test)]
mod tests;
