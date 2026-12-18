//! Only the model rewrites rules. Check its proposal against the file, never the session notes.
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;
use std::time::SystemTime;

use nexo_core::compat::{rules_path, REMEMBERED};
use regex::Regex;
use tokio::fs;
use tokio::io::AsyncWriteExt;

use super::{undated, ToolContext, ToolOutput, Value};

pub(super) const HELP: &str = "On request: full file shortened losslessly. With global/project scope only.";

// Compare whole tokens, not substrings: 80 is not 8080, nor /opt/a a prefix we can drop from /opt/ab.
fn anchors(text: &str) -> BTreeSet<&str> {
    static LITERAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s:``.+?``)|`[^`\n]+`|"(?:[^"\\\n]|\\.)+"|\B'[^'\n]+'\B|“[^”\n]+”|‘[^’\n]+’|«[^»\n]+»"#).unwrap()
    });
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"[\w.+-]+://(?:[^\s`"'()<>|“”‘’«»]|\([^()\s]*\))+|[\w~@#%+./\\-]+(?:[:,]\d+(?:\.\d+)*)*"#).unwrap()
    });
    static ID: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(?:id|hash|sha|uuid|name)\b[ :=]+([\w.-]+)").unwrap());
    static MONEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\p{Sc}[\t\p{Zs}]*[-+]?\d+(?:[.,]\d+)*|[-+]?\d+(?:[.,]\d+)*[\t\p{Zs}]*\p{Sc}").unwrap()
    });
    let words =
        TOKEN.find_iter(text).map(|m| m.as_str().trim_end_matches(['.', ',', ';', ':', '!', '?', ']', '。', '，']));
    let mut anchors: BTreeSet<_> = words
        .filter(|w| {
            w.starts_with('#') && w.len() > 1 && !w.starts_with("##")
                || w.contains(['/', '\\', '_', '.', '@'])
                || w.chars().any(|c| c.is_numeric() || c.is_uppercase() || (c.is_alphabetic() && !c.is_lowercase()))
                || (w.len() >= 7 && w.bytes().all(|c| c.is_ascii_hexdigit()))
        })
        .collect();
    anchors.extend(ID.captures_iter(text).map(|id| id.get(1).unwrap().as_str().trim_end_matches('.')));
    anchors.extend(LITERAL.find_iter(text).map(|m| m.as_str()));
    anchors.extend(MONEY.find_iter(text).map(|m| m.as_str()));
    anchors
}

// Don't choose between assignments, even if the proposal keeps both values elsewhere.
fn assignments<'a>(
    text: &'a str,
    source: &str,
    errors: &mut Vec<String>,
    kept: &mut BTreeSet<&'a str>,
) -> HashMap<String, (usize, &'a str)> {
    static PAIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([\w.-]+)\s*([=:])\s*(.+)$").unwrap());
    let mut seen = HashMap::new();
    let mut fence: Option<(&str, usize)> = None;
    let mut at = 0;
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        let line = raw.trim();
        let start = at;
        at += raw.len();
        if let Some((mark, from)) = fence {
            if line.starts_with(mark) && line.trim_start_matches(&mark[..1]).is_empty() {
                kept.insert(text[from..at].trim_end());
                fence = None;
            }
            continue;
        }
        if line.starts_with("```") || line.starts_with("~~~") {
            let end = line.len() - line.trim_start_matches(&line[..1]).len();
            fence = Some((&line[..end], start));
            continue;
        }
        if line.eq_ignore_ascii_case(REMEMBERED) {
            kept.insert(REMEMBERED);
        }
        if line.starts_with('|') {
            // Names and scalar cells can be entirely lowercase. Leave prose cells free to shorten.
            kept.extend(line.split('|').map(str::trim).filter(|s| !s.is_empty() && s.split_whitespace().count() <= 2));
        }
        let line = undated(line.trim_start_matches(['-', '*', '•']).trim_start());
        let pair = PAIR.captures(line);
        let (key, value) = if let Some(ref pair) = pair {
            let value = pair.get(3).unwrap().as_str();
            // A heading followed by a sentence isn't a setting.
            if &pair[2] == ":"
                && (value.starts_with("//")
                    || (value.contains(char::is_whitespace) && value.ends_with(['.', '!', '?'])))
            {
                continue;
            }
            (&pair[1], value)
        } else if let Some((key, value)) = line.trim_matches('|').split_once('|') {
            if value.contains('|') || key.contains("---") || !line.starts_with('|') {
                continue;
            }
            (key.trim(), value.trim())
        } else {
            continue;
        };
        let key = key.to_lowercase();
        let (first, was) = seen.entry(key.clone()).or_insert((i + 1, value));
        if *was != value {
            errors.push(format!("conflict for {key} in {source} lines {first} and {}", i + 1));
        }
    }
    if let Some((_, from)) = fence {
        kept.insert(text[from..].trim_end());
    }
    seen
}

pub(super) async fn run(args: &Value, ctx: &ToolContext) -> ToolOutput {
    let scope = args["scope"].as_str().unwrap_or_default();
    let Some(new) = args["compact"].as_str().filter(|s| !s.trim().is_empty()) else {
        return ToolOutput::error(HELP);
    };
    if !matches!(scope, "project" | "global") || !args.as_object().is_some_and(|o| o.len() == 2) {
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
    if !meta.is_file() || meta.len() > crate::util::MAX_FILE_BYTES {
        return Ok(ToolOutput::error("compact needs a regular rules file of at most 32 MiB, not a link"));
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
        return Ok(ToolOutput::error("cannot compact a hard-linked file atomically"));
    }
    if meta.permissions().readonly() {
        return Ok(ToolOutput::error("the rules file is read-only"));
    }
    let old = fs::read_to_string(path).await?;
    if new.contains('\0') || nexo_core::strip_invisible_unicode(new) != new {
        return Ok(ToolOutput::error("remove invisible formatting from the proposal"));
    }
    if nexo_core::redact::redact(&old) != old || nexo_core::redact::redact(new) != new {
        return Ok(ToolOutput::error("rules appear to contain a secret; remove it before compacting"));
    }
    let mut errors = Vec::new();
    let (mut required, mut kept) = (anchors(&old), anchors(new));
    let original = assignments(&old, "file", &mut errors, &mut required);
    let proposed = assignments(new, "proposal", &mut errors, &mut kept);
    for (key, (line, value)) in original {
        if proposed.get(&key).is_none_or(|(_, next)| value != *next) {
            errors.push(format!("conflict: missing or changed {key} from file line {line}"));
        }
    }
    let missing: Vec<_> = required.difference(&kept).copied().collect();
    if !missing.is_empty() {
        errors.push(format!("missing anchors: {}", missing.join(", ")));
    }
    if new.len() >= old.len() {
        errors.push("proposal is not shorter".into());
    }
    if !errors.is_empty() {
        return Ok(ToolOutput::error(crate::util::cap_text(&errors.join("\n"), super::MAX_CHARS)));
    }

    let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let backup = path.with_file_name(format!("{}.{stamp}.bak", path.file_name().unwrap().to_string_lossy()));
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    let mut copy = options.write(true).create_new(true).open(&backup).await?;
    let saved = async {
        copy.write_all(old.as_bytes()).await?;
        copy.flush().await?;
        copy.sync_all().await
    }
    .await;
    drop(copy);
    if let Err(e) = saved {
        let _ = fs::remove_file(&backup).await;
        return Err(e);
    }
    crate::util::write_target(path, new.as_bytes(), Some(old.as_bytes())).await?;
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
