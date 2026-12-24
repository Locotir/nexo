//! The names of a call's arguments. A model that learned another harness sends that harness's names: the ones that
//! mean the same are taken (one table for every tool, not told to the model), and a call with an argument the tool
//! does not have is answered with the names it takes.

use serde_json::Value;

use super::{Tool, ToolOutput};

/// A tool, another harness's name of an argument, and ours: those seen in recorded sessions. Only names with the same
/// meaning and unit: a `timeout_ms` is no `timeout`.
const SAME: &[(&str, &str, &str)] = &[
    ("jobs", "timeout", "wait"),
    ("bash", "run_in_background", "background"),
    ("web_fetch", "max_length", "max_chars"),
];

/// What nexo itself writes among the arguments: a `workflow` call's pinned file.
const OURS: &str = "pinned";
/// What a protocol gives in place of arguments that are not JSON.
const NOT_JSON: &str = "_raw";

/// Gives the arguments of a call to `tool` the names the tool has. A name of the tool that is there already wins.
pub fn rename_args(tool: &str, args: &mut Value) {
    let Some(map) = args.as_object_mut() else { return };
    for (of, from, to) in SAME {
        if *of == tool && !map.contains_key(*to) {
            // `jobs` waits 600 s at most, so more is another harness's milliseconds: answered as unknown, not guessed
            let secs = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
            if *from == "timeout" && map.get(*from).and_then(secs).is_some_and(|n| n > 600.0) {
                continue;
            }
            if let Some(v) = map.remove(*from) {
                map.insert((*to).to_string(), v);
            }
        }
    }
}

/// `out` of a call to `tool`, with the names the tool takes when the call had one it does not know, or failed without
/// one it needs. A server's tool is left alone: the server checks its own.
pub fn name_args(tool: &dyn Tool, args: &Value, mut out: ToolOutput) -> ToolOutput {
    let Some(given) = args.as_object().filter(|_| tool.server().is_none()) else { return out };
    let parameters = tool.spec().parameters;
    let Some(known) = parameters["properties"].as_object().filter(|k| !k.is_empty()) else { return out };
    let unknown: Vec<&str> =
        given.keys().map(String::as_str).filter(|k| !known.contains_key(*k) && *k != OURS).collect();
    let needed = parameters["required"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let short = given.is_empty() || needed.into_iter().any(|k| !given.contains_key(k));
    if unknown.is_empty() && !(out.is_error && short) {
        return out;
    }
    let what = match unknown[..] {
        [] => String::new(),
        [NOT_JSON] => "the arguments were not valid JSON; ".to_string(),
        // cut: a broken call can have a whole text for a name
        _ => {
            let names: Vec<String> =
                unknown.iter().map(|k| format!("`{}`", k.chars().take(40).collect::<String>())).collect();
            format!("unknown: {}; ", names.join(", "))
        }
    };
    let takes: Vec<&str> = known.keys().map(String::as_str).collect();
    out.content.push_str(&format!("\n[{what}`{}` takes: {}]", tool.name(), takes.join(", ")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ToolSpec;
    use crate::tool::{ToolContext, ToolKind};
    use serde_json::json;

    struct Fake;

    #[async_trait::async_trait]
    impl Tool for Fake {
        fn name(&self) -> &str {
            "write"
        }
        fn spec(&self) -> ToolSpec {
            let parameters = json!({"type": "object", "properties": {"path": {}, "content": {}}, "required": ["path"]});
            ToolSpec { name: "write".into(), description: String::new(), parameters }
        }
        fn kind(&self) -> ToolKind {
            ToolKind::Write
        }
        fn summary(&self, _: &Value) -> String {
            String::new()
        }
        async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
            ToolOutput::ok("")
        }
    }

    fn renamed(tool: &str, mut args: Value) -> Value {
        rename_args(tool, &mut args);
        args
    }

    #[test]
    fn the_names_of_other_harnesses_become_ours() {
        assert_eq!(renamed("jobs", json!({"id": 2, "timeout": 60})), json!({"id": 2, "wait": 60}));
        let run = |name: &str| json!({"command": "ls", name: true});
        assert_eq!(renamed("bash", run("run_in_background")), run("background"));
        assert_eq!(renamed("web_fetch", json!({"max_length": 9})), json!({"max_chars": 9}));
        // ours wins, another tool's name is not touched, and a different unit is no equivalent
        for (tool, args) in [
            ("jobs", json!({"id": 2, "wait": 5, "timeout": 60})),
            ("bash", json!({"command": "x", "timeout": 5})),
            ("jobs", json!({"id": 2, "timeout": 30000})),
            ("jobs", json!({"id": 2, "timeout": "30000"})),
            ("bash", json!({"command": "x", "timeout_ms": 5000})),
            ("mcp__x__jobs", json!({"timeout": 5})),
        ] {
            assert_eq!(renamed(tool, args.clone()), args);
        }
    }

    #[test]
    fn a_missing_or_unknown_argument_is_answered_with_the_names_the_tool_takes() {
        let said = |args: Value, out: ToolOutput| name_args(&Fake, &args, out).content;
        let failed = || ToolOutput::error("write: `path` is required");
        let takes = "`write` takes: path, content]";
        assert_eq!(said(json!({}), failed()), format!("write: `path` is required\n[{takes}"));
        assert_eq!(said(json!({"content": "x"}), failed()), format!("write: `path` is required\n[{takes}"));
        let raw = said(json!({"_raw": "{\"path\": \"a"}), failed());
        assert!(raw.ends_with(&format!("[the arguments were not valid JSON; {takes}")), "{raw}");
        // a call that worked is told what it asked for in vain
        assert_eq!(
            said(json!({"path": "a", "mode": 1}), ToolOutput::ok("done")),
            format!("done\n[unknown: `mode`; {takes}")
        );
        // nothing to say: a good call, and a failure that is not about the arguments
        assert_eq!(said(json!({"path": "a"}), ToolOutput::ok("done")), "done");
        assert_eq!(said(json!({"path": "a", "pinned": "f"}), ToolOutput::error("denied")), "denied");
    }
}
