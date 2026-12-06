//! `write`: a whole file.

use async_trait::async_trait;
use nexo_core::{Compact, Tool, ToolContext, ToolDisplay, ToolKind, ToolOutput, ToolSpec};
use serde_json::{json, Value};

use crate::util::{display_path, is_binary, outside_note, resolve, str_arg, utf16_text, write_atomic, MAX_FILE_BYTES};

pub struct Write;

/// The first 8 KiB of a file, what `is_binary` looks at.
async fn read_head(path: &std::path::Path) -> std::io::Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::with_capacity(8192);
    tokio::fs::File::open(path).await?.take(8192).read_to_end(&mut buf).await?;
    Ok(buf)
}

/// What the new content changes about the line ends and the byte order mark of the file it
/// replaces, as a fact, or `None` when both stay as they were. Nothing is kept or rewritten: a
/// write is the model's text as given.
fn format_change(old: &[u8], content: &str) -> Option<String> {
    let (old_crlf, old_bom) = (old.windows(2).any(|w| w == b"\r\n"), old.starts_with(&[0xEF, 0xBB, 0xBF]));
    let (new_crlf, new_bom) = (content.contains("\r\n"), content.starts_with('\u{FEFF}'));
    let ends = |crlf: bool| if crlf { "CRLF line ends" } else { "LF line ends" };
    let mark = |bom: bool| if bom { "a UTF-8 BOM" } else { "no BOM" };
    let (mut was, mut now) = (Vec::new(), Vec::new());
    if old_crlf != new_crlf {
        was.push(ends(old_crlf));
        now.push(ends(new_crlf));
    }
    if old_bom != new_bom {
        was.push(mark(old_bom));
        now.push(mark(new_bom));
    }
    if was.is_empty() {
        return None;
    }
    Some(format!("the file it replaced used {}; the new content has {}", was.join(" and "), now.join(" and ")))
}

/// How to see what `read` cut from the lines `cut` of `path`: the part past its first `read::LINE_CHARS` chars, from a
/// shell. At most five lines are named in the command; the others need the same.
fn cut_how(cut: &[usize], path: &std::path::Path, cwd: &std::path::Path) -> String {
    const NAMED: usize = 5;
    let named: Vec<String> = cut.iter().take(NAMED).map(|n| format!("{n}p")).collect();
    let script = format!("'{}'", named.join(";"));
    let more = if cut.len() > NAMED {
        format!(", and the same for the other {} lines", cut.len() - NAMED)
    } else {
        String::new()
    };
    let of = if cut.len() == 1 { "that line" } else { "those lines" };
    format!(
        "`read` shows no more of {of}; `bash` shows the rest: `sed -n {} {} | cut -c{}-`{more}. \
         `edit` changes part of the file without replacing it",
        script,
        crate::program::shell_quoted(&display_path(cwd, path)),
        crate::read::LINE_CHARS + 1
    )
}

#[async_trait]
impl Tool for Write {
    fn name(&self) -> &str {
        "write"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "write".into(),
            description: "Write a whole file, creating it and its parent directories, or replacing its \
                          content. Prefer `edit` for part of an existing file."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "content": {"type": "string"},
                    "check": {"type": "string", "description": "Short command to run after; exit and tail come back."}
                },
                "required": ["path", "content"]
            }),
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact {
            description: "Write a whole file, creating its directories; use `edit` for part of a file.",
            params: &[("check", "Command to run after")],
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Write
    }

    fn summary(&self, args: &Value) -> String {
        match str_arg(args, "path") {
            Some(p) => format!("write {p}"),
            None => "write (no path)".into(),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(p) = str_arg(&args, "path") else {
            return ToolOutput::error("write: `path` is required");
        };
        let Some(content) = args.get("content").and_then(Value::as_str) else {
            return ToolOutput::error("write: `content` (a string) is required");
        };
        let path = resolve(&ctx.cwd, p);
        let shown = format!("{}{}", display_path(&ctx.cwd, &path), outside_note(&ctx.cwd, &path));
        if path.is_dir() {
            return ToolOutput::error(format!("write: {shown} is a directory"));
        }
        if tokio::fs::metadata(&path).await.is_ok_and(|m| !m.file_type().is_file()) {
            return ToolOutput::error(format!("write: {shown} is not a regular file (device, pipe or socket)"));
        }
        // a file too large to load: only its head is read, for the binary check, and the diff starts empty
        let huge = tokio::fs::metadata(&path).await.map(|m| m.len() > MAX_FILE_BYTES).unwrap_or(false);
        let read = if huge { read_head(&path).await } else { tokio::fs::read(&path).await };
        let mut format_note = String::new();
        let old = match read {
            // UTF-16 text looks binary (a NUL in every other byte); the fact is what the file is
            Ok(b) if is_binary(&b) && utf16_text(&b).is_some() => {
                return ToolOutput::error(format!(
                    "write: {shown} is UTF-16 text, not UTF-8; not overwriting it, change it with `bash` in its own encoding"
                ));
            }
            Ok(b) if is_binary(&b) => {
                return ToolOutput::error(format!("write: {shown} is a binary file; not overwriting it"));
            }
            // another encoding (Latin-1, CP1252, Shift-JIS): replacing it with UTF-8 text would change it silently,
            // as `edit` refuses; a head cut in the middle of a character (no `error_len`) is not a bad byte
            Ok(b) if std::str::from_utf8(&b).err().is_some_and(|e| !huge || e.error_len().is_some()) => {
                let at = std::str::from_utf8(&b).err().map_or(0, |e| e.valid_up_to());
                return ToolOutput::error(format!(
                    "write: {shown} is not UTF-8 text (invalid byte at offset {at}); not overwriting it, change it with `bash` in its own encoding"
                ));
            }
            Ok(_) if huge => Some(String::new()),
            Ok(b) => {
                // the file is valid UTF-8 here, so `same` is a plain byte compare
                format_note = format_change(&b, content).map(|n| format!("; {n}")).unwrap_or_default();
                Some(String::from_utf8_lossy(&b).into_owned())
            }
            Err(_) => None,
        };
        // A huge old file was not read in full, so do not guess which characters are new.
        let (cleaned, stripped) = if huge {
            (content.to_string(), String::new())
        } else {
            crate::marks::strip_added(old.as_deref().unwrap_or(""), content)
        };
        let content = cleaned.as_str();
        let same = old.as_deref().is_some_and(|o| !huge && o == content);
        // the size of what is replaced (a huge file was read only in part: its size is the file's own)
        let old_bytes = match &old {
            Some(_) if huge => tokio::fs::metadata(&path).await.map(|m| m.len()).unwrap_or(0),
            Some(o) => o.len() as u64,
            None => 0,
        };
        if same {
            return ToolOutput::error(format!("write: {shown} already has this content; nothing to write{stripped}"));
        }
        if let Some(why) = ctx.seen.unseen(&path) {
            // lines `read` cut stay cut however often it is called: reading again would only repeat the refusal
            let how = match ctx.seen.cut_only(&path) {
                Some(cut) => cut_how(&cut, &path, &ctx.cwd),
                None => "`read` it first, or use `edit` to change part of it".to_string(),
            };
            return ToolOutput::error(format!(
                "write: {shown} already exists and {why}; replacing it would lose what is there. {how}"
            ));
        }
        // the folders this write creates: the highest one that is missing, and how many there are, so a stray
        // folder (a path the model spelled wrongly) is told with where it was made
        let mut new_dirs = 0usize;
        let mut top_new = None;
        if let Some(parent) = path.parent() {
            for a in parent.ancestors().take_while(|a| !a.as_os_str().is_empty()) {
                if tokio::fs::metadata(a).await.is_ok() {
                    break;
                }
                new_dirs += 1;
                top_new = Some(a);
            }
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                return ToolOutput::error(format!("write: cannot create {}: {e}", parent.display()));
            }
        }
        let made = match (top_new, new_dirs) {
            (Some(top), 1) => format!("new folder: {}", nexo_core::shell::slashed(top)),
            (Some(top), n) => format!("new folders: {} and {} below it", nexo_core::shell::slashed(top), n - 1),
            _ => String::new(),
        };
        let new_folders = if made.is_empty() { String::new() } else { format!("; {made}") };
        if let Err(e) = write_atomic(&path, content.as_bytes()).await {
            // the folders made for this file stay, empty: the model is told, not left to find them
            let left =
                if made.is_empty() { String::new() } else { format!("; made before it failed and left empty: {made}") };
            return ToolOutput::error(format!("write: cannot write {shown}: {e}{left}"));
        }
        if tokio::fs::read(&path).await.ok().as_deref() != Some(content.as_bytes()) {
            return ToolOutput::error(format!(
                "write: {shown} is not as intended after the write; read it before going on"
            ));
        }
        // all of it is the model's own text now
        ctx.seen.whole(&path);
        let lines = content.lines().count();
        let what = if old.is_some() { "replaced" } else { "created" };
        // what was there before: its size and what the new text changes
        let was = match &old {
            Some(_) if huge => format!("was {old_bytes} bytes (too large to count its lines), "),
            Some(o) => {
                let (added, removed) = crate::edit::line_changes(o, content);
                format!(
                    "was {} ({old_bytes} bytes), +{added} −{removed} lines, ",
                    nexo_core::count(o.lines().count(), "line")
                )
            }
            None => String::new(),
        };
        let now = match &old {
            Some(o) if !huge => crate::edit::now_text(o, content),
            _ => crate::edit::whole(content).unwrap_or_default(),
        };
        let now = if now.is_empty() { String::new() } else { format!("\nfile now:\n{now}") };
        let marks =
            if huge { None } else { crate::marks::added_for_path(old.as_deref().unwrap_or(""), content, &path) };
        let marks = marks.map(|m| format!("\n{m}")).unwrap_or_default();
        // a step-level check after the whole step covers a source file inside the project folder only
        let diag = if crate::edit_check::step_covers(ctx, &path) {
            String::new()
        } else {
            crate::edit_check::report(&path).await
        };
        let proof = match str_arg(&args, "check").filter(|c| !c.trim().is_empty()) {
            Some(c) => crate::postcheck::run_own(c, ctx).await,
            None => String::new(),
        };
        ToolOutput::ok(format!(
            "{what} {shown}: file now has {} ({} bytes), {was}{}{format_note}{new_folders}{now}{stripped}{marks}{diag}{proof}",
            nexo_core::count(lines, "line"),
            content.len(),
            crate::edit::VERIFIED
        ))
        .with_display(ToolDisplay::Diff {
            path: shown,
            old: old.unwrap_or_default(),
            new: content.to_string(),
            start_line: 1,
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod format_tests;

#[cfg(test)]
mod marks_tests;
