use super::*;

/// Whether `block` is in a message of the person's already: said once, it is not said again.
pub(super) fn repeated(texts: &[String], block: &str) -> bool {
    texts.iter().any(|t| t.contains(block))
}

/// What the lines of one request may still take.
pub(super) struct Room {
    pub(super) left: u64,
    pub(super) chars: usize,
    /// No budget to attach with: no line is admitted.
    pub(super) legacy: bool,
}

impl Room {
    /// Adds `block` to `out.lines` when it fits the characters and the tokens left and the conversation has not said
    /// it yet.
    fn say(&mut self, out: &mut Admitted, texts: &[String], block: String) -> bool {
        let tokens = orient::attached_tokens(block.len());
        if self.legacy || self.chars + block.len() > LINES_CHARS || tokens > self.left || repeated(texts, &block) {
            return false;
        }
        self.chars += block.len();
        self.left -= tokens;
        out.spent += tokens;
        out.lines.push(block);
        true
    }

    /// Adds `block` like [`Room::say`] but without the token and character limits: the line of a file the person
    /// named that did not come, which is one short line and always said. The room left only goes down, to 0 at
    /// the least. Still silent with no budget to attach with, and for a line the conversation has said already.
    fn must(&mut self, out: &mut Admitted, texts: &[String], block: String) -> bool {
        if self.legacy || repeated(texts, &block) {
            return false;
        }
        let tokens = orient::attached_tokens(block.len());
        self.chars += block.len();
        self.left = self.left.saturating_sub(tokens);
        out.spent += tokens;
        out.lines.push(block);
        true
    }
}

/// The line of a named file that did not come, so the model still has its path and size: why it did not, and that
/// it can read the file itself.
pub(super) fn bare_line(file: &FoundFile, why: &str) -> String {
    format!("{} ({}): not attached, {why}. Read it if you need its lines.", file.shown, size_text(file.size))
}

/// The line of a folder: its path, how many entries it has and the first of them (at most [`FOLDER_ENTRIES`] and
/// [`FOLDER_CHARS`] characters), then how many more there are.
pub(super) fn folder_line(shown: &str, entries: &[String]) -> String {
    let total = entries.len();
    let mut body = String::new();
    let mut count = 0usize;
    for e in entries.iter().take(FOLDER_ENTRIES) {
        let add = if body.is_empty() { e.len() } else { e.len() + 2 };
        if body.len() + add > FOLDER_CHARS {
            break;
        }
        if !body.is_empty() {
            body.push_str(", ");
        }
        body.push_str(e);
        count += 1;
    }
    if total == 0 {
        body.push_str("(empty)");
    } else if count < total {
        body.push_str(&format!(", … and {} more", total - count));
    }
    format!("{shown}/ (folder, {}): {body}", nexo_core::count(total, "entry"))
}

/// What of `found` goes into the request: the files whole (at most [`NAMED_FILES`], the model not holding them
/// already), and the lines about the rest, together within `budget` tokens and 6,000 characters. Lines that are
/// already in the conversation are not said again; a path the read policy does not let the model read is left out.
///
/// With no budget to attach with (`agent.attach_budget` of 0), only the project files the message wrote a path or
/// a bare name for come, whole, as before: no heads, listings, definitions or missing lines.
///
/// A named file that does not come whole and whose head does not come either (no room, or no text to show) is never
/// dropped without a trace: it gets one short line with its path and size ([`bare_line`]), outside the limits of
/// the room.
pub(in crate::turn) fn admit(st: &State, found: Found, budget: u64) -> Admitted {
    let mut out = Admitted::default();
    if !st.config.agent.attach_named_files {
        return out;
    }
    let legacy = st.config.agent.attach_budget == 0;
    let said = orient::carried(&st.history);
    // attached to an earlier request, or included in one: the conversation holds it while that copy is current
    let held = |shown: &str, real: &Path| {
        said.contains(shown) && std::fs::read(real).is_ok_and(|b| st.reads.shown_unchanged(real, &b))
    };
    let texts: Vec<String> = st.history.iter().filter(|m| m.role == Role::User).map(|m| m.text()).collect();
    let allowed = |shown: &str| {
        st.perm.decide("read", ToolKind::Read, &serde_json::json!({ "path": shown }), &st.cwd) == Decision::Allow
    };
    let mut room = Room { left: budget, chars: 0, legacy };
    let mut taken = 0usize;
    for file in &found.files {
        let direct = file.project && (file.how == How::Path || (file.how == How::Exact && !file.shown.contains('/')));
        if (legacy && !direct) || held(&file.shown, &file.real) || !allowed(&file.shown) {
            continue;
        }
        let tokens = orient::attached_tokens(file.size as usize);
        let whole = (file.single() || legacy)
            && file.size <= NAMED_FILE_BYTES
            && taken < NAMED_FILES
            && (legacy || tokens <= room.left);
        if whole {
            let bytes = match std::fs::read(&file.real) {
                Ok(b) if std::str::from_utf8(&b).is_ok() => b,
                _ => {
                    room.must(&mut out, &texts, bare_line(file, "not text"));
                    continue;
                }
            };
            // the model holds the whole file (it wrote it, or its command made it and printed it) and it is unchanged
            let made = orient::made_in_work(&st.worked, &file.real);
            taken += 1;
            if let Some(how) = st.reads.held_whole(&file.real, &bytes, made) {
                out.lines.push(format!(
                    "{}: {how}, unchanged since; not attached again. Read it if you need its lines.",
                    file.shown
                ));
                continue;
            }
            if !legacy {
                room.left -= tokens;
            }
            out.whole.push(Attachment { path: PathBuf::from(&file.shown) });
            continue;
        }
        if legacy {
            continue;
        }
        // a file found by a direct reach has no head yet: read it now, only for a file that gets here
        let read = if file.head.is_none() { head_of(&file.real, file.size) } else { None };
        let Some(head) = file.head.as_ref().or(read.as_ref()) else {
            room.must(&mut out, &texts, bare_line(file, "not text"));
            continue;
        };
        let shown_lines = head.text.lines().count();
        let count = match head.lines {
            Some(n) if !head.cut => nexo_core::count(n, "line"),
            Some(n) if shown_lines < n => format!("{}; first {shown_lines} lines", nexo_core::count(n, "line")),
            Some(n) => format!("{}; cut at {HEAD_BYTES} bytes", nexo_core::count(n, "line")),
            None => format!("over {}; first {shown_lines} lines", size_text(COUNT_BYTES)),
        };
        let header = format!("{} ({}, {count}):", file.shown, size_text(file.size));
        let block = if head.text.is_empty() { header } else { fenced(&header, &file.real, &head.text) };
        // not the head: the file's path and size at least, unless the conversation has the head already
        let said_before = repeated(&texts, &block);
        if !room.say(&mut out, &texts, block) && !said_before {
            room.must(&mut out, &texts, bare_line(file, "over what this request may carry"));
        }
    }
    if legacy {
        return out;
    }

    for folder in &found.folders {
        if !allowed(&folder.shown) {
            continue;
        }
        room.say(&mut out, &texts, folder_line(&folder.shown, &folder.entries));
    }

    for def in &found.defs {
        let Some(first) = def.defs.first() else { continue };
        if !allowed(&first.shown) {
            continue;
        }
        let at: Vec<String> = def.defs.iter().map(|d| format!("{}:{}", d.shown, d.line)).collect();
        if !room.say(&mut out, &texts, format!("{}: defined at {}", def.word, at.join(", "))) {
            continue;
        }
        if held(&first.shown, &def.real) {
            continue;
        }
        let tokens = orient::attached_tokens(first.size as usize);
        let already = out.whole.iter().any(|a| a.path == Path::new(&first.shown));
        if def.defs.len() == 1
            && first.size <= NAMED_FILE_BYTES
            && taken < NAMED_FILES
            && tokens <= room.left
            && !already
        {
            let Ok(bytes) = std::fs::read(&def.real) else { continue };
            if std::str::from_utf8(&bytes).is_err() {
                continue;
            }
            let made = orient::made_in_work(&st.worked, &def.real);
            if st.reads.held_whole(&def.real, &bytes, made).is_some() {
                continue;
            }
            taken += 1;
            room.left -= tokens;
            out.whole.push(Attachment { path: PathBuf::from(&first.shown) });
        } else if let Some((a, b, text)) = &def.excerpt {
            if !already {
                let header = format!("{} ({}; lines {a}-{b}):", first.shown, size_text(first.size));
                room.say(&mut out, &texts, fenced(&header, &def.real, text));
            }
        }
    }

    for line in found.missing {
        room.say(&mut out, &texts, line);
    }
    out
}
