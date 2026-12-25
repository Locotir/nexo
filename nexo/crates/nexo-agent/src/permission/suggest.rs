//! What the person sees when asked: flag words, rules to adopt, and saving one.

use std::path::Path;

use nexo_core::tool::ToolKind;
use serde_json::Value;

use super::bash::{is_assignment, simple_commands};
use super::paths::path_forms;
use super::rules::{rule_matches, spelled, target_of};

/// A flag of a call as the bash tool reads it (`true`, or the text `true`, `yes`, `1`).
pub(super) fn is_flag(args: &Value, key: &str) -> bool {
    nexo_tools::util::bool_arg(args, key)
}

/// What a call does beyond what its command says, in words for the person: it keeps running after
/// nexo exits. Empty for a plain call.
pub fn flag_words(kind: ToolKind, args: &Value) -> Vec<&'static str> {
    let mut out = Vec::new();
    if kind == ToolKind::Exec && is_flag(args, "detach") {
        out.push("detached: keeps running after nexo exits");
    }
    out
}

/// The summary of a request with the flag words after the tool name, where a narrow window still shows
/// them: `bash (detached: keeps running after nexo exits): cargo x`. Unchanged when there are none.
pub fn with_flags(summary: String, tool: &str, words: &[&str]) -> String {
    if words.is_empty() {
        return summary;
    }
    let rest = summary.strip_prefix(tool).map(|r| r.trim_start_matches(':').trim_start()).unwrap_or(&summary);
    format!("{tool} ({}): {rest}", words.join(", "))
}

/// The patterns for how the first simple command of `cmd` starts: its program (with the variables set before it),
/// then its program and next word. A rule must match every command of a line, so no other start could cover it.
fn command_starts(cmd: &str) -> Vec<String> {
    let (parts, _) = simple_commands(cmd, false);
    let words: Vec<&str> = parts.first().map(|p| p.split_whitespace().collect()).unwrap_or_default();
    let program = words.iter().take_while(|w| is_assignment(w)).count() + 1;
    let mut out = Vec::new();
    for n in program..=words.len().min(program + 1) {
        let start = words[..n].join(" ");
        // a pattern with one of these is matched against the whole line, and its `*` would run on past a `;`; a quote
        // or a backslash may have been cut in the middle
        if start.contains([';', '&', '|', '`', '$', '\'', '"', '\\']) {
            break;
        }
        // ` *` needs more text after it: where nothing follows, the rule is the command itself
        let rest = if words.len() > n { " *" } else { "" };
        out.push(format!("{}{rest}", spelled(&start)));
    }
    out
}

/// Rules the person may adopt instead of being asked again for this call.
pub fn suggested_rules(tool: &str, kind: ToolKind, args: &Value, cwd: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if super::asks_every_time(tool, kind, args) {
        return out;
    }
    if tool == "workflow" {
        // for one saved file as it is now (name and hash); none for text the model wrote, and none when the
        // name does not load
        return match args.get(crate::workflow::tool::PIN).and_then(Value::as_str) {
            Some(s) if args.get("inline").and_then(Value::as_str).is_none_or(|t| t.trim().is_empty()) => {
                vec![format!("workflow({s})")]
            }
            _ => out,
        };
    }
    match (kind, target_of(kind, args)) {
        (ToolKind::Exec, Some(cmd)) => {
            out = command_starts(&cmd).into_iter().map(|p| format!("{tool}({p})")).collect();
            out.retain(|r| rule_matches(r, tool, kind, args, cwd));
            // no start covers every command of the line: the line itself, or the same question comes back
            if out.is_empty() {
                out.push(format!("{tool}({})", spelled(cmd.trim())));
                out.retain(|r| rule_matches(r, tool, kind, args, cwd));
            }
            // the condition it waits for is asked about on its own: the rule has to cover both
            if let Some(c) = super::wait_condition(tool, args) {
                let one = serde_json::json!({ "command": c });
                out.retain(|r| rule_matches(r, tool, kind, &one, cwd));
            }
            // with nothing of its own to offer, `always` would allow every command: offer no rule
            out.retain(|r| !rule_holds_secret(r));
            if out.is_empty() {
                return out;
            }
        }
        (ToolKind::Read | ToolKind::Write | ToolKind::Search, Some(p)) => {
            let forms = path_forms(&p, cwd);
            let shown = forms.get(1).cloned().unwrap_or_else(|| forms[0].clone());
            out.push(format!("{tool}({shown})"));
            let dir = Path::new(&shown).parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
            out.push(if dir.is_empty() { format!("{tool}(**)") } else { format!("{tool}({dir}/**)") });
        }
        (ToolKind::Network, Some(host)) => {
            out.push(format!("{tool}({host})"));
        }
        _ => {}
    }
    out.retain(|r| !rule_holds_secret(r));
    out.push(tool.to_string());
    out.dedup();
    out
}

/// True when a rule candidate embeds a literal credential, token, URL password, or inline secret assignment.
fn rule_holds_secret(rule: &str) -> bool {
    matches!(nexo_core::redact::redact(rule), std::borrow::Cow::Owned(_))
}

/// Adds `rule` to `[permissions] allow` of `<project_dir>/config.toml`, keeping
/// the rest of the file as it is. Refuses rules that contain literal secrets.
pub fn persist_rule(project_dir: &Path, rule: &str) -> anyhow::Result<()> {
    if rule_holds_secret(rule) {
        anyhow::bail!("refusing to persist permission rule containing a literal secret");
    }
    crate::config_edit::push(&project_dir.join("config.toml"), &["permissions"], "allow", rule)
}

#[cfg(test)]
mod secret_tests {
    use super::*;

    #[test]
    fn suggested_and_persisted_rules_refuse_literal_secrets() {
        let cwd = std::path::Path::new("/tmp");
        let rules = suggested_rules(
            "bash",
            ToolKind::Exec,
            &serde_json::json!({"command": "API_KEY=sk-1234567890abcdef123456 curl https://user:pass@example.com"}),
            cwd,
        );
        assert!(rules.iter().all(|r| !r.contains("sk-1234567890abcdef")), "{rules:?}");
        assert!(rules.iter().all(|r| !r.contains("user:pass")), "{rules:?}");
        let d = tempfile::tempdir().unwrap();
        assert!(persist_rule(d.path(), "bash(API_KEY=sk-1234567890abcdef123456 *)").is_err());
        assert!(persist_rule(d.path(), "bash(curl https://user:secret@host *)").is_err());
    }
}
