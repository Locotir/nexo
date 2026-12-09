//! Zero-mutation intake capping with content-addressed `ref:sha256` disk archiving.
//!
//! Noisy oversized tool outputs (`bash`, `grep`, `glob`, `web_fetch`) are trimmed ONCE at admission
//! — keeping head + distinct error/diagnostic/summary lines + tail — before they enter session
//! history, archiving the verbatim raw payload to disk under its SHA-256 digest. Because the cap
//! happens before the message is ever sent to the model, it saves context growth with zero
//! prompt-cache invalidation while keeping the full payload reversible.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use sha2::{Digest, Sha256};

/// Outputs at or below this character threshold enter history verbatim.
pub(crate) const DEFAULT_CAP_CHARS: usize = 18_000;
/// Budget for leading lines kept verbatim.
const HEAD_CHARS: usize = 5_000;
/// Budget for distinct diagnostic/error/summary lines extracted from the middle.
const MID_DIAG_CHARS: usize = 4_000;
/// Budget for trailing lines kept verbatim.
const TAIL_CHARS: usize = 5_000;
/// Maximum diagnostic lines pulled from the middle span.
const MAX_MID_DIAG_LINES: usize = 48;
/// Maximum characters per extracted middle diagnostic line.
const MAX_DIAG_LINE_CHARS: usize = 240;

static DIAG_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:^error(?:\[[A-Za-z0-9_]+\])?:|^warning(?:\[[A-Za-z0-9_]+\])?:|^fatal:|\bFAILED\b|\bFAIL\b|^--- FAIL|\bpanicked at\b|Traceback \(most recent call last\)|^(?:\w+\.)*\w*(?:Error|Exception)\b:?|\btest result:|\b\d+\s+passed\b|\b\d+\s+failed\b|\bexit (?:code|status)\b)",
    )
    .unwrap()
});

/// Lowercase hex SHA-256 of `text`.
pub(crate) fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Store `raw` under `<dir>/<sha256>.txt` if not already present, returning `(path, full_sha256)`.
pub(crate) fn archive_in(dir: &Path, raw: &str) -> std::io::Result<(PathBuf, String)> {
    let hash = sha256_hex(raw);
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{hash}.txt"));
    if !path.exists() {
        let tmp = dir.join(format!("{hash}.{}.tmp", std::process::id()));
        write_private(&tmp, raw.as_bytes())?;
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            if !path.exists() {
                return Err(e);
            }
        }
    }
    Ok((path, hash))
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    f.write_all(bytes)?;
    f.flush()
}

fn clip_line(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        line.to_string()
    } else {
        let head: String = line.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn is_exit_marker(line: &str) -> bool {
    let t = line.trim();
    t.starts_with("[exit code") && t.ends_with(']')
}

/// Deterministically cap an oversized noisy tool output (`bash`, `grep`, `glob`, `web_fetch`)
/// at admission, archiving the raw text in `archive_dir` with `ref:sha256:<hash16>`.
/// Returns `None` if the tool is not eligible, the output is within `cap_chars`, or it already
/// carries an intake reference marker.
pub(crate) fn cap_at_intake(tool: &str, raw: &str, archive_dir: &Path, cap_chars: usize) -> Option<String> {
    if !matches!(tool, "bash" | "grep" | "glob" | "web_fetch") {
        return None;
    }
    if raw.len() <= cap_chars || raw.contains("ref:sha256:") {
        return None;
    }
    let lines: Vec<&str> = raw.lines().collect();
    if lines.len() < 12 {
        return None;
    }

    // Preserve a trailing `[exit code N]` line separately so loop guards always see it cleanly.
    let exit_line = lines.iter().rev().find(|l| !l.trim().is_empty()).copied().filter(|l| is_exit_marker(l));
    let body_end = if exit_line.is_some() {
        lines.iter().rposition(|l| is_exit_marker(l)).unwrap_or(lines.len())
    } else {
        lines.len()
    };
    let body = &lines[..body_end];
    if body.len() < 10 {
        return None;
    }

    // 1. Head lines within HEAD_CHARS.
    let mut head_idx = 0usize;
    let mut head_used = 0usize;
    let mut head = Vec::new();
    while head_idx < body.len() && head_used + body[head_idx].len() < HEAD_CHARS {
        head_used += body[head_idx].len() + 1;
        head.push(body[head_idx]);
        head_idx += 1;
    }
    if head.is_empty() {
        head.push(body[0]);
        head_idx = 1;
    }

    // 2. Tail lines within TAIL_CHARS (never overlapping head).
    let mut tail_start = body.len();
    let mut tail_used = 0usize;
    while tail_start > head_idx && tail_used + body[tail_start - 1].len() < TAIL_CHARS {
        tail_start -= 1;
        tail_used += body[tail_start].len() + 1;
    }
    if tail_start == body.len() && body.len() > head_idx {
        tail_start = body.len() - 1;
    }
    let tail = &body[tail_start..];
    if tail_start <= head_idx + 2 {
        return None;
    }

    // 3. Distinct error/warning/test-summary lines from the omitted middle span.
    let mut seen_diag = HashSet::new();
    let mut mid_diag = Vec::new();
    let mut mid_used = 0usize;
    for (rel, &line) in body[head_idx..tail_start].iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || !DIAG_LINE.is_match(trimmed) {
            continue;
        }
        let clipped = clip_line(trimmed, MAX_DIAG_LINE_CHARS);
        if !seen_diag.insert(clipped.clone()) {
            continue;
        }
        let numbered = format!("L{}: {clipped}", head_idx + rel + 1);
        if mid_used + numbered.len() + 1 > MID_DIAG_CHARS || mid_diag.len() >= MAX_MID_DIAG_LINES {
            break;
        }
        mid_used += numbered.len() + 1;
        mid_diag.push(numbered);
    }

    let archived = archive_in(archive_dir, raw).ok();
    let hash = archived.as_ref().map(|(_, h)| h.clone()).unwrap_or_else(|| sha256_hex(raw));
    let short_hash = &hash[..16];
    let omitted = tail_start.saturating_sub(head_idx);
    let kept = head.len() + mid_diag.len() + tail.len();

    let mut out = String::with_capacity(HEAD_CHARS + MID_DIAG_CHARS + TAIL_CHARS + 512);
    out.push_str(&head.join("\n"));
    out.push_str(&format!("\n\n[intake: {omitted} middle lines omitted"));
    if !mid_diag.is_empty() {
        out.push_str(&format!("; {} diagnostic/summary lines extracted", mid_diag.len()));
    }
    out.push_str("]\n");
    if !mid_diag.is_empty() {
        out.push_str(&mid_diag.join("\n"));
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&tail.join("\n"));
    match archived {
        Some((path, _)) => out.push_str(&format!(
            "\n\n[intake capped: {} lines ({} chars) -> {} kept; full output archived at {} (ref:sha256:{short_hash})]",
            lines.len(),
            raw.len(),
            kept,
            path.display()
        )),
        None => out.push_str(&format!(
            "\n\n[intake capped: {} lines ({} chars) -> {} kept (ref:sha256:{short_hash})]",
            lines.len(),
            raw.len(),
            kept
        )),
    }
    if let Some(ex) = exit_line {
        out.push_str("\n\n");
        out.push_str(ex);
    }
    (out.len() + 512 < raw.len()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_bash_log_is_capped_with_diagnostics_tail_exit_code_and_sha256_archive() {
        let dir = tempfile::tempdir().unwrap();
        let mut raw = String::new();
        for i in 0..400 {
            raw.push_str(&format!("   Compiling dep-{i:03} v0.1.0 (/workspace/dep_{i:03})\n"));
        }
        raw.push_str("error[E0433]: failed to resolve: use of undeclared crate `missing_mod`\n");
        for i in 400..800 {
            raw.push_str(&format!("   Compiling dep-{i:03} v0.1.0 (/workspace/dep_{i:03})\n"));
        }
        raw.push_str("test result: FAILED. 11 passed; 1 failed\n\n[exit code 101]");
        assert!(raw.len() > DEFAULT_CAP_CHARS);

        let capped = cap_at_intake("bash", &raw, dir.path(), DEFAULT_CAP_CHARS).expect("should cap noisy log");
        assert!(capped.len() < raw.len(), "capped {} >= raw {}", capped.len(), raw.len());
        assert!(capped.contains("Compiling dep-000"), "head preserved");
        assert!(capped.contains("error[E0433]"), "middle error line preserved");
        assert!(capped.contains("test result: FAILED. 11 passed; 1 failed"), "tail preserved");
        assert!(capped.contains("[exit code 101]"), "exit code preserved");
        assert!(capped.contains("ref:sha256:"), "content hash pointer included");

        let hash = sha256_hex(&raw);
        let archived = dir.path().join(format!("{hash}.txt"));
        assert_eq!(std::fs::read_to_string(&archived).unwrap(), raw);
        // Never double-caps an already-capped output.
        assert!(cap_at_intake("bash", &capped, dir.path(), DEFAULT_CAP_CHARS).is_none());
    }

    #[test]
    fn read_tool_and_small_outputs_pass_through_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let big = "fn line() {}\n".repeat(3_000);
        assert!(cap_at_intake("read", &big, dir.path(), DEFAULT_CAP_CHARS).is_none());
        assert!(cap_at_intake("bash", "short ok\n", dir.path(), DEFAULT_CAP_CHARS).is_none());
    }
}
