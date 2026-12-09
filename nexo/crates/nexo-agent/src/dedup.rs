//! Identical output deduplication for `bash`, `grep`, and `glob` within a session.
//!
//! When the model re-runs a command or search whose output is byte-for-byte identical to an earlier
//! call still visible in the current context view, nexo sends a compact reference note instead of
//! repeating the full payload. Asking the exact same call a second time right after seeing the note
//! returns the full output (escape hatch, matching [`crate::reads::Reads`]).

use std::collections::{HashMap, HashSet};

use nexo_core::message::{Message, Part};
use nexo_core::ToolOutput;
use serde_json::Value;

/// Outputs shorter than this are cheaper to send verbatim than to replace with a note.
const MIN_DEDUP_CHARS: usize = 240;

const NOTE_PREFIX: &str = "[same output as earlier ";

#[derive(Debug, Default)]
pub(crate) struct OutputDedup {
    calls: usize,
    dirty_gen: u64,
    in_view: HashSet<String>,
    entries: HashMap<(String, String), Entry>,
}

#[derive(Debug, Clone)]
struct Entry {
    hash: u64,
    is_error: bool,
    call_id: String,
    call_num: usize,
    lines: usize,
    gen: u64,
    noted: bool,
}

impl OutputDedup {
    pub(crate) fn clear(&mut self) {
        self.calls = 0;
        self.dirty_gen = 0;
        self.in_view.clear();
        self.entries.clear();
    }

    /// Record a file write or state-mutating shell execution so dedup notes reflect that
    /// changes happened since the earlier call.
    pub(crate) fn note_mutation(&mut self) {
        self.dirty_gen = self.dirty_gen.saturating_add(1);
    }

    /// Refresh which tool-result `call_id`s are currently whole in the model's context view.
    /// Outputs masked or evicted by RACE are never treated as still in view.
    pub(crate) fn note_view(&mut self, messages: &[Message]) {
        self.in_view.clear();
        for m in messages {
            for p in &m.content {
                if let Part::ToolResult { call_id, content, .. } = p {
                    let whole = content.iter().any(|part| match part {
                        Part::Text { text } => !text.contains("[curator] ") && !is_dedup_note(text),
                        _ => false,
                    });
                    if whole {
                        self.in_view.insert(call_id.clone());
                    }
                }
            }
        }
    }

    /// Inspect a finished `bash`, `grep`, or `glob` call. Returns a compact dedup note when the
    /// output is identical to an earlier call still in view; otherwise records this call and
    /// returns `None` so the full output is sent.
    pub(crate) fn check(&mut self, tool: &str, args: &Value, call_id: &str, out: &ToolOutput) -> Option<String> {
        if !matches!(tool, "bash" | "grep" | "glob" | "web_fetch") || !out.images.is_empty() {
            return None;
        }
        let body = out.content.as_str();
        if body.len() < MIN_DEDUP_CHARS {
            return None;
        }
        let key = (tool.to_string(), args_key(tool, args)?);
        let hash = fnv1a(body.as_bytes());
        self.calls += 1;
        let num = self.calls;
        let lines = body.lines().count();

        if let Some(prev) = self.entries.get_mut(&key) {
            if prev.hash == hash && prev.is_error == out.is_error && self.in_view.contains(&prev.call_id) && !prev.noted
            {
                prev.noted = true;
                let state = if prev.gen == self.dirty_gen { "unchanged" } else { "identical after edits" };
                let mut note = format!(
                    "{NOTE_PREFIX}{tool} call #{} ({} lines, {state}; still in view above; run again for full output)]",
                    prev.call_num, prev.lines
                );
                // Preserve non-zero exit code marker so loop guards and exit-code readers agree.
                if let Some(code) = nexo_core::shell::exit_code_in(body) {
                    if code != 0 {
                        note.push_str(&format!("\n\n[exit code {code}]"));
                    }
                }
                return Some(note);
            }
        }

        // Record this call as the latest whole anchor.
        self.in_view.insert(call_id.to_string());
        self.entries.insert(
            key,
            Entry {
                hash,
                is_error: out.is_error,
                call_id: call_id.to_string(),
                call_num: num,
                lines,
                gen: self.dirty_gen,
                noted: false,
            },
        );
        None
    }
}

pub(crate) fn is_dedup_note(text: &str) -> bool {
    text.trim_start().starts_with(NOTE_PREFIX)
}

fn args_key(tool: &str, args: &Value) -> Option<String> {
    match tool {
        "bash" => {
            if args.get("background").and_then(Value::as_bool).unwrap_or(false)
                || args.get("detach").and_then(Value::as_bool).unwrap_or(false)
            {
                return None;
            }
            let cmd = args.get("command").and_then(Value::as_str)?.trim();
            (!cmd.is_empty()).then(|| cmd.to_string())
        }
        "grep" | "glob" | "web_fetch" => serde_json::to_string(args).ok(),
        _ => None,
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn identical_grep_and_bash_outputs_dedup_once_and_escape_hatch_on_repeat() {
        let mut d = OutputDedup::default();
        let big = (0..30).map(|i| format!("src/file.rs:{i}: match line content here\n")).collect::<String>();
        let out = ToolOutput::ok(big.clone());
        let args = json!({"pattern": "match", "path": "src"});

        assert!(d.check("grep", &args, "c1", &out).is_none());
        let stub = d.check("grep", &args, "c2", &out).expect("second identical call should dedup");
        assert!(is_dedup_note(&stub), "{stub}");
        assert!(stub.contains("unchanged"));
        // Escape hatch: asking a third time immediately returns the full output.
        assert!(d.check("grep", &args, "c3", &out).is_none());
    }

    #[test]
    fn dedup_preserves_exit_code_and_notes_edits_and_respects_view_eviction() {
        let mut d = OutputDedup::default();
        let err_out = ToolOutput::ok(format!("{}\n\n[exit code 1]", "error line detail ".repeat(25)));
        let args = json!({"command": "cargo check"});
        assert!(d.check("bash", &args, "c1", &err_out).is_none());
        d.note_mutation();
        let stub = d.check("bash", &args, "c2", &err_out).expect("identical after edit still dedups with note");
        assert!(stub.contains("identical after edits"), "{stub}");
        assert_eq!(nexo_core::shell::exit_code_in(&stub), Some(1));

        // Once RACE masks or evicts c1, full output is returned again.
        d.note_view(&[]);
        assert!(d.check("bash", &args, "c3", &err_out).is_none());
    }
}
