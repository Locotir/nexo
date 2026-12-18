//! Only the model rewrites rules. Check its proposal against the file, never the session notes.
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;
use std::time::SystemTime;

use nexo_core::compat::{rules_path, REMEMBERED};
use regex::Regex;
use tokio::fs;
use tokio::io::AsyncWriteExt;

use super::{undated, ToolContext, ToolOutput, Value};

pub(super) const HELP: &str =
    "On request, full shorter rules file (scope global/project only, no text). Merge repeats, \
     drop filler, keep every fact, exact value and exception. Report conflicts instead.";

// Compare whole tokens, not substrings: 80 is not 8080, nor /opt/a a prefix we can drop from /opt/ab.
fn anchors(text: &str) -> BTreeSet<&str> {
    static LITERAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"`[^`\n]+`|"[^"\n]+"|\B'[^'\n]+'\B|“[^”\n]+”|‘[^’\n]+’|«[^»\n]+»"#).unwrap());
    static TOKEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"[\w.+-]+://[^\s`"'()<>]+|[\w~@#%+./\\-]+(?:[:,]\d+)*"#).unwrap());
    static ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:id|hash|sha|uuid)\b[ :=]+([\w.-]+)").unwrap());
    let words = TOKEN.find_iter(text).map(|m| m.as_str().trim_end_matches(['.', ',', ';', ':']));
    let mut anchors: BTreeSet<_> = words
        .filter(|w| {
            w.starts_with('#') && w.len() > 1 && !w.starts_with("##")
                || w.contains(['/', '\\', '_', '.', '@'])
                || w.chars().any(|c| c.is_numeric() || c.is_uppercase())
                || (w.len() >= 7 && w.bytes().all(|c| c.is_ascii_hexdigit()))
        })
        .collect();
    anchors.extend(ID.captures_iter(text).map(|id| id.get(1).unwrap().as_str().trim_end_matches('.')));
    anchors.extend(LITERAL.find_iter(text).map(|m| m.as_str()));
    if text.lines().any(|l| l.trim().eq_ignore_ascii_case(REMEMBERED)) {
        anchors.insert(REMEMBERED);
    }
    anchors
}

// Don't choose between different assignments, even if the proposal keeps both values elsewhere.
fn conflicts<'a>(text: &'a str, source: &str, errors: &mut Vec<String>) -> HashMap<String, (usize, &'a str)> {
    static PAIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([\w.-]+)\s*(?:=\s*|:\s*)(.+)$").unwrap());
    let mut seen = HashMap::new();
    for (i, line) in text.lines().enumerate() {
        let line = undated(line.trim().trim_start_matches(['-', '*', '•']).trim_start());
        let Some(pair) = PAIR.captures(line) else { continue };
        let key = pair[1].to_lowercase();
        if pair[2].starts_with("//") {
            continue;
        }
        let value = pair.get(2).unwrap().as_str();
        let (first, was) = seen.entry(key.clone()).or_insert((i + 1, value));
        if *was != value {
            errors.push(format!("conflict for {key} in {source} lines {first} and {}", i + 1));
        }
    }
    seen
}

pub(super) async fn run(args: &Value, ctx: &ToolContext) -> ToolOutput {
    let scope = args["scope"].as_str().unwrap_or_default();
    let Some(new) = args["compact"].as_str().filter(|s| !s.trim().is_empty()) else {
        return ToolOutput::error(HELP);
    };
    if !matches!(scope, "project" | "global") || args.as_object().unwrap().len() != 2 {
        return ToolOutput::error(HELP);
    }
    let Some(path) = rules_path(scope, &ctx.cwd) else { return ToolOutput::error(HELP) };
    match apply(&path, new).await {
        Ok(result) => result,
        Err(e) => ToolOutput::error(format!("cannot compact {}: {e}", path.display())),
    }
}

async fn apply(path: &std::path::Path, new: &str) -> std::io::Result<ToolOutput> {
    let meta = fs::symlink_metadata(path).await?;
    if !meta.is_file() {
        return Ok(ToolOutput::error("compact needs a regular rules file, not a link"));
    }
    // write_atomic preserves hard links by writing in place, which isn't atomic.
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
        return Ok(ToolOutput::error("cannot compact a hard-linked file atomically"));
    }
    let old = fs::read_to_string(path).await?;
    if nexo_core::redact::redact(&old) != old || nexo_core::redact::redact(new) != new {
        return Ok(ToolOutput::error("rules appear to contain a secret; remove it before compacting"));
    }
    let mut errors = Vec::new();
    let original = conflicts(&old, "file", &mut errors);
    let proposed = conflicts(new, "proposal", &mut errors);
    for (key, (line, value)) in original {
        if let Some((other, next)) = proposed.get(&key) {
            if !value.contains(char::is_whitespace) && value != *next {
                errors.push(format!("conflict for {key}: file line {line}, proposal line {other}"));
            }
        }
    }
    let kept = anchors(new);
    let missing: Vec<_> = anchors(&old).difference(&kept).copied().collect();
    if !missing.is_empty() {
        errors.push(format!("missing anchors: {}", missing.join(", ")));
    }
    if new.len() >= old.len() {
        errors.push("proposal is not shorter".into());
    }
    if !errors.is_empty() {
        return Ok(ToolOutput::error(errors.join("\n")));
    }

    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let backup = path.with_file_name(format!("{}.{stamp}.bak", path.file_name().unwrap().to_string_lossy()));
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    let mut copy = options.write(true).create_new(true).open(&backup).await?;
    copy.write_all(old.as_bytes()).await?;
    copy.sync_all().await?;
    if fs::read(path).await? != old.as_bytes() {
        return Ok(ToolOutput::error("rules changed during compaction; read them again"));
    }
    crate::util::write_atomic(path, new.as_bytes()).await?;
    Ok(ToolOutput::ok(format!(
        "{}: {} -> {} lines, {} -> {} bytes; backup {}",
        path.display(),
        old.lines().count(),
        new.lines().count(),
        old.len(),
        new.len(),
        backup.display()
    )))
}
