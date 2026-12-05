//! Asking before a tool acts.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::tool::{ToolDisplay, ToolKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PermissionMode {
    /// Ask before writes and commands.
    #[default]
    Ask,
    /// Writes go through; ask before commands.
    AcceptEdits,
    /// Never ask (rules in `deny` still hold). Called `yolo`; `auto` is an old name that still parses.
    #[serde(rename = "yolo")]
    Auto,
    /// Only reads and searches.
    ReadOnly,
    /// Reads and searches while the model works out a plan; it ends when the
    /// person approves the plan (`exit_plan`).
    Plan,
}

impl PermissionMode {
    /// Whether only reads, searches and page fetches run in this mode.
    pub fn reads_only(&self) -> bool {
        matches!(self, PermissionMode::ReadOnly | PermissionMode::Plan)
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            PermissionMode::Ask => "ask",
            PermissionMode::AcceptEdits => "accept-edits",
            PermissionMode::Auto => "yolo",
            PermissionMode::ReadOnly => "read-only",
            PermissionMode::Plan => "plan",
        }
    }

    pub fn parse(s: &str) -> Option<PermissionMode> {
        match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "ask" | "default" => Some(PermissionMode::Ask),
            "accept-edits" | "edits" => Some(PermissionMode::AcceptEdits),
            "auto" | "yolo" | "bypass" => Some(PermissionMode::Auto),
            "read-only" | "readonly" => Some(PermissionMode::ReadOnly),
            "plan" | "planning" => Some(PermissionMode::Plan),
            _ => None,
        }
    }
}

/// Every spelling `parse` takes also works in a config file, not only on the command line and in
/// `NEXO_PERMISSION_MODE`: the derived impl took the canonical names and `auto` alone, and any
/// other name (`bypass`, `accept_edits`, `Plan`) failed the whole config load.
impl<'de> Deserialize<'de> for PermissionMode {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        PermissionMode::parse(&s).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown permission mode {s:?}; use ask, accept-edits, yolo, read-only or plan"
            ))
        })
    }
}

/// What the agent asks the person before a call runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PermissionRequest {
    pub id: String,
    pub tool: String,
    pub kind: ToolKind,
    /// One line: what the call does.
    pub summary: String,
    /// The diff, command or arguments, for the dialog.
    pub detail: ToolDisplay,
    /// Rules the person may adopt to not be asked again (`bash(git *)`, `write(src/**)`).
    pub suggested_rules: Vec<String>,
    /// The sub-agent that asks (its profile name); None: the main agent.
    #[serde(default)]
    pub agent: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PermissionDecision {
    Allow,
    /// Allow and remember `rule` for the session (or the project when `persist`).
    AllowAlways {
        rule: String,
        persist: bool,
    },
    Deny {
        reason: Option<String>,
    },
}

/// Who answers: the interface (a dialog) or a policy (headless).
#[async_trait]
pub trait PermissionGate: Send + Sync {
    async fn ask(&self, req: PermissionRequest) -> PermissionDecision;
}

/// A question the agent puts to the person: pick one (or several) of the
/// options, or write an answer of their own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    /// A word or two for the title (`Approach`, `Plan`).
    pub header: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    /// Several options may be picked.
    #[serde(default)]
    pub multi: bool,
    /// Unix time in milliseconds at which an untouched question resolves, if any.
    #[serde(default)]
    pub auto_at_ms: Option<u64>,
    /// The plan to approve, as markdown (the `exit_plan` question).
    #[serde(default)]
    pub plan: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
}

#[cfg(test)]
mod yolo_name_tests {
    use super::*;

    #[test]
    fn auto_is_an_old_name_for_yolo() {
        assert_eq!(PermissionMode::Auto.as_str(), "yolo");
        for s in ["yolo", "auto", "Auto", "bypass"] {
            assert_eq!(PermissionMode::parse(s), Some(PermissionMode::Auto), "{s}");
        }
        #[derive(Deserialize)]
        struct T {
            mode: PermissionMode,
        }
        for s in ["yolo", "auto"] {
            let t: T = toml::from_str(&format!("mode = '{s}'")).unwrap();
            assert_eq!(t.mode, PermissionMode::Auto, "{s}");
        }
        assert_eq!(serde_json::to_string(&PermissionMode::Auto).unwrap(), "\"yolo\"");
    }

    #[test]
    fn every_name_the_command_line_takes_works_in_a_config_file() {
        let names = [
            ("ask", PermissionMode::Ask),
            ("default", PermissionMode::Ask),
            ("accept-edits", PermissionMode::AcceptEdits),
            ("accept_edits", PermissionMode::AcceptEdits),
            ("edits", PermissionMode::AcceptEdits),
            ("yolo", PermissionMode::Auto),
            ("auto", PermissionMode::Auto),
            ("bypass", PermissionMode::Auto),
            ("read-only", PermissionMode::ReadOnly),
            ("readonly", PermissionMode::ReadOnly),
            ("plan", PermissionMode::Plan),
            ("planning", PermissionMode::Plan),
            ("Plan", PermissionMode::Plan),
        ];
        for (name, want) in names {
            let c: crate::config::PermissionsConfig = toml::from_str(&format!("mode = '{name}'")).unwrap();
            assert_eq!(c.mode, want, "{name}");
        }
    }

    #[test]
    fn the_canonical_names_survive_a_round_trip_through_toml() {
        for m in [
            PermissionMode::Ask,
            PermissionMode::AcceptEdits,
            PermissionMode::Auto,
            PermissionMode::ReadOnly,
            PermissionMode::Plan,
        ] {
            let text = toml::to_string(&crate::config::PermissionsConfig { mode: m, ..Default::default() }).unwrap();
            let back: crate::config::PermissionsConfig = toml::from_str(&text).unwrap();
            assert_eq!(back.mode, m, "{text}");
        }
    }

    #[test]
    fn an_unknown_mode_in_a_config_file_names_the_valid_ones() {
        let e = toml::from_str::<crate::config::PermissionsConfig>("mode = 'bogus'").unwrap_err().to_string();
        assert!(
            e.contains("unknown permission mode \"bogus\"") && e.contains("accept-edits, yolo, read-only or plan"),
            "{e}"
        );
    }
}
