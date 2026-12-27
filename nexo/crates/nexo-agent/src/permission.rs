//! Who may run what: the mode, the rules, and what to suggest when asking.
//!
//! A rule is `tool` (any call of it) or `tool(glob)`, where the glob is
//! matched against the call's *target*: the command for `bash`
//! (`bash(git *)`, `bash(cargo test*)`), the path for file tools
//! (`edit(src/**)`, `read(/etc/*)`), and the tool name for the rest
//! (`mcp__server__*`). `deny` beats `allow` beats the mode.

use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

use nexo_core::config::PermissionsConfig;
use nexo_core::permission::PermissionMode;
use nexo_core::tool::ToolKind;
use serde_json::Value;

mod bash;
mod paths;
mod rules;
mod suggest;

#[cfg(test)]
mod flag_tests;
#[cfg(test)]
mod note_scope_tests;
#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Allow,
    Deny(String),
    Ask,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    pub mode: PermissionMode,
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

/// Tools that touch nothing outside the conversation: never asked about (a `deny` rule still holds).
pub use nexo_core::tool::catalog::ALWAYS_ALLOWED;

use paths::editable;
pub(crate) use rules::local_targets;
use rules::{names_a_path, uploaded_folders};
use suggest::is_flag;

pub use paths::is_sensitive;
pub use rules::{hidden_goes, host_of, rule_matches, rule_matches_as, target_of};
pub use suggest::{flag_words, persist_rule, suggested_rules, with_flags};

/// Tools that read by running the project's own code (a language server or compiler runs its build
/// scripts and macros): asked about like a command, never run where only reads may.
pub const RUNS_PROJECT_CODE: &[&str] = &["diagnostics"];

/// The condition a `bash` call runs again and again before its command.
pub fn wait_condition<'a>(tool: &str, args: &'a Value) -> Option<&'a str> {
    args.get("wait_until").and_then(Value::as_str).map(str::trim).filter(|c| tool == "bash" && !c.is_empty())
}

/// A call without its [`wait_condition`], and the kind it is of on its own.
fn without_wait(args: &Value) -> (ToolKind, Value) {
    let mut alone = args.clone();
    if let Some(o) = alone.as_object_mut() {
        o.remove("wait_until");
    }
    (nexo_core::Tool::call_kind(&nexo_tools::bash::Bash, &alone), alone)
}

/// A command no allow rule and no mode covers, so none is offered for it: one that outlives nexo, and one that
/// writes into a program under the debugger or attaches to a process.
pub fn asks_every_time(tool: &str, kind: ToolKind, args: &Value) -> bool {
    kind == ToolKind::Exec && (is_flag(args, "detach") || nexo_tools::bash::changes_a_program(tool, args))
}

impl Policy {
    pub fn from_config(cfg: &PermissionsConfig) -> Policy {
        Policy { mode: cfg.mode, allow: cfg.allow.clone(), deny: cfg.deny.clone() }
    }

    pub fn decide(&self, tool: &str, kind: ToolKind, args: &Value, cwd: &Path) -> Decision {
        // a call of several files is judged file by file, as if each were asked for alone: one denied
        // file denies the call, one that needs asking asks for the call
        let many = match kind {
            ToolKind::Read | ToolKind::Search => nexo_core::tool::has_paths(args),
            ToolKind::Write => args.get("files").is_some_and(|f| f.as_array().is_some_and(|a| !a.is_empty())),
            _ => false,
        };
        let mut ask = false;
        if let Some(c) = wait_condition(tool, args) {
            // the command and the condition it waits for, each as if it were asked for alone
            let (command, condition) = self.decide_wait(tool, args, c, cwd);
            match (command, condition) {
                (Decision::Deny(why), _) => return Decision::Deny(why),
                (_, Decision::Deny(why)) => return Decision::Deny(format!("wait_until: {why}")),
                (a, b) => ask = a == Decision::Ask || b == Decision::Ask,
            }
        } else if many {
            for p in nexo_core::tool::call_paths(args) {
                let mut one = args.clone();
                if let Some(o) = one.as_object_mut() {
                    o.remove("paths");
                    o.remove("files");
                    o.remove("check");
                    o.insert("path".into(), Value::String(p));
                }
                match self.decide_one(tool, kind, &one, cwd) {
                    Decision::Deny(why) => return Decision::Deny(why),
                    Decision::Ask => ask = true,
                    Decision::Allow => {}
                }
            }
        } else {
            match self.decide_one(tool, kind, args, cwd) {
                Decision::Deny(why) => return Decision::Deny(why),
                Decision::Ask => ask = true,
                Decision::Allow => {}
            }
        }
        // the command an edit or a write asks to run after it is judged as a command of its own
        if kind == ToolKind::Write {
            if let Some(c) = args.get("check").and_then(Value::as_str).filter(|c| !c.trim().is_empty()) {
                match self.decide_one("bash", ToolKind::Exec, &serde_json::json!({"command": c}), cwd) {
                    Decision::Deny(why) => return Decision::Deny(format!("check command: {why}")),
                    Decision::Ask => ask = true,
                    Decision::Allow => {}
                }
            }
        }
        // a call the tool refuses runs nothing: no question about it
        if ask && !(tool == "bash" && nexo_tools::bash::refused_unasked(args).is_some()) {
            Decision::Ask
        } else {
            Decision::Allow
        }
    }

    /// What is decided for a command and for the condition `cond` it waits for.
    fn decide_wait(&self, tool: &str, args: &Value, cond: &str, cwd: &Path) -> (Decision, Decision) {
        let (kind, alone) = without_wait(args);
        let command = self.decide_one(tool, kind, &alone, cwd);
        let (kind, alone) = without_wait(&serde_json::json!({ "command": cond }));
        (command, self.decide_one(tool, kind, &alone, cwd))
    }

    /// The rules to offer for a call this policy asks about. Where only the command or only the condition it waits
    /// for is not allowed yet, the rules for that one: with it the call is not asked about again. Where both are not
    /// and no rule covers the two, those for the command: the next question is about the condition alone.
    pub fn rules_to_offer(&self, tool: &str, kind: ToolKind, args: &Value, cwd: &Path) -> Vec<String> {
        if let Some(c) = wait_condition(tool, args) {
            match self.decide_wait(tool, args, c, cwd) {
                (Decision::Ask, Decision::Allow) => {
                    return suggested_rules(tool, ToolKind::Exec, &without_wait(args).1, cwd)
                }
                (Decision::Allow, Decision::Ask) => {
                    return suggested_rules(tool, ToolKind::Exec, &serde_json::json!({ "command": c }), cwd)
                }
                (Decision::Ask, Decision::Ask) => {
                    let mut rules = suggested_rules(tool, kind, args, cwd);
                    let condition = suggested_rules(tool, ToolKind::Exec, &serde_json::json!({ "command": c }), cwd);
                    // without a rule for the condition the same question would come back all the same
                    if rules.is_empty() && !condition.is_empty() {
                        rules = suggested_rules(tool, ToolKind::Exec, &without_wait(args).1, cwd);
                        // every command is more than either of the two asks for
                        rules.retain(|r| r != tool);
                    }
                    return rules;
                }
                _ => {}
            }
        }
        suggested_rules(tool, kind, args, cwd)
    }

    fn decide_one(&self, tool: &str, kind: ToolKind, args: &Value, cwd: &Path) -> Decision {
        // What would wipe the machine beyond doubt runs in no mode and by no rule. Every form of the line is
        // judged (each simple command, what its wrappers run, the scripts it hands a shell), so `sudo -u root
        // rm -rf /` and `bash -lc 'rm -rf ~'` weigh the same as the bare command. Best effort: a script written
        // to a file and run later, or `python -c`, is out of its sight; isolate nexo externally if needed.
        if kind == ToolKind::Exec {
            let why = target_of(kind, args).and_then(|c| {
                bash::floor_forms(&c).iter().find_map(|f| nexo_supervise::policy::catastrophic_from(f, cwd))
            });
            if let Some(why) = why {
                return Decision::Deny(format!("never run: {why}"));
            }
        }
        if let Some(r) = self.deny.iter().find(|r| rule_matches_as(r, tool, kind, args, cwd, true)) {
            return Decision::Deny(format!("denied by rule `{r}`"));
        }
        // a note that saves a rule is a write to the instructions file: decided like one
        if tool == "note" {
            let scope = args.get("scope").and_then(Value::as_str).unwrap_or("session");
            if let Some(file) = nexo_core::compat::rules_path(scope, cwd) {
                let file = serde_json::json!({"path": file.to_string_lossy()});
                return self.decide("edit", ToolKind::Write, &file, cwd);
            }
        }
        if ALWAYS_ALLOWED.contains(&tool) || (tool == "ultracode_execute" && self.mode == PermissionMode::Plan) {
            return Decision::Allow;
        }
        if self.mode == PermissionMode::Plan && matches!(tool, "task" | "workflow") {
            return Decision::Deny("plan mode".into());
        }
        // reading a web page changes nothing here: read-only mode still asks for it
        let reads = matches!(kind, ToolKind::Read | ToolKind::Search | ToolKind::Network);
        // A plan must not start a workflow before the person approves it. Read-only mode still
        // permits workflows subject to their normal approval and per-call permissions.
        if self.mode.reads_only() && !reads && !(tool == "workflow" && self.mode == PermissionMode::ReadOnly) {
            return Decision::Deny(format!("{} mode", self.mode.as_str()));
        }
        // it reads, but by starting the project's own build tools (build scripts, macros, plugins),
        // which can do anything a command can: not where only reads run, asked about as a command is
        if RUNS_PROJECT_CODE.contains(&tool) {
            if self.mode.reads_only() {
                return Decision::Deny(format!("{} mode: {tool} starts the project's build tools", self.mode.as_str()));
            }
            if self.mode != PermissionMode::Auto && !self.allow.iter().any(|r| rule_matches(r, tool, kind, args, cwd)) {
                return Decision::Ask;
            }
        }
        // yolo, which asks about nothing, keeps its meaning
        if self.mode != PermissionMode::Auto && asks_every_time(tool, kind, args) {
            return Decision::Ask;
        }
        // keys and credentials are read only when asked, or by a rule that names their path
        if matches!(kind, ToolKind::Read | ToolKind::Search)
            && self.mode != PermissionMode::Auto
            && target_of(kind, args).is_some_and(|p| is_sensitive(&p, cwd))
        {
            let named = self.allow.iter().any(|r| names_a_path(r) && rule_matches(r, tool, kind, args, cwd));
            return if named { Decision::Allow } else { Decision::Ask };
        }
        // a browser opens local files as pages and uploads them to sites: a key file named that way is
        // asked about too, even under a bare `browser` rule, unless a rule names its path; a folder as well, as
        // nobody looked at what is in it
        if kind == ToolKind::Network && self.mode != PermissionMode::Auto {
            let mut keys: Vec<String> = local_targets(args).into_iter().filter(|p| is_sensitive(p, cwd)).collect();
            keys.extend(uploaded_folders(args, cwd));
            if !keys.is_empty() {
                let covered = |p: &String| {
                    let one = serde_json::json!({ "path": p });
                    self.allow.iter().any(|r| names_a_path(r) && rule_matches(r, tool, ToolKind::Read, &one, cwd))
                };
                return if keys.iter().all(covered) { Decision::Allow } else { Decision::Ask };
            }
        }
        if self.allow.iter().any(|r| rule_matches(r, tool, kind, args, cwd)) {
            return Decision::Allow;
        }
        match (self.mode, kind) {
            (PermissionMode::Auto, _) => Decision::Allow,
            (_, ToolKind::Read | ToolKind::Search) => Decision::Allow,
            (PermissionMode::AcceptEdits, ToolKind::Write) if editable(args, cwd) => Decision::Allow,
            _ => Decision::Ask,
        }
    }

    pub fn add_allow(&mut self, rule: &str) {
        if !self.allow.iter().any(|r| r == rule) {
            self.allow.push(rule.to_string());
        }
    }
}
