//! MCP tools bound to a skill: a skill's `mcp-servers` front matter names servers (or single
//! `mcp__server__tool` names) whose tools are not offered until that skill has been loaded. Only the tools some
//! skill claims are hidden; the others stay as they are. A session's unlocked skills only grow, and the
//! tools they reveal go at the end of the list in unlock order, so the cached start of a request does not move.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::ToolSet;
use crate::message::{Message, Part};
use crate::provider::ToolSpec;

fn open(skills: &[String], unlocked: &[String]) -> bool {
    skills.iter().any(|s| unlocked.iter().any(|u| u.eq_ignore_ascii_case(s)))
}

impl ToolSet {
    /// The hidden MCP tools: tool name -> the skills that claim it (loading any of them reveals it).
    pub fn gates(&self) -> BTreeMap<String, Vec<String>> {
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        // most sessions have no MCP tools
        if !self.tools.values().any(|t| t.server().is_some()) {
            return out;
        }
        for (skill, entries) in self.tools.get("skill").map(|t| t.skill_mcp()).unwrap_or_default() {
            for t in self.tools.values() {
                let Some(server) = t.server() else { continue };
                if entries.iter().any(|e| e == server || e == t.name()) {
                    let v = out.entry(t.name().to_string()).or_default();
                    if !v.contains(&skill) {
                        v.push(skill.clone());
                    }
                }
            }
        }
        out
    }

    /// The skill to load first when `tool` is hidden and none of its skills is in `unlocked`.
    pub fn locked_by(&self, tool: &str, unlocked: &[String]) -> Option<String> {
        let gates = self.gates();
        let skills = gates.get(tool)?;
        (!open(skills, unlocked)).then(|| skills[0].clone())
    }

    /// The set without any hidden tool (what small-window shortening is counted over).
    pub fn without_gated(&self) -> ToolSet {
        let gates = self.gates();
        let mut set = self.clone();
        set.tools.retain(|n, _| !gates.contains_key(n));
        set
    }

    /// [`ToolSet::specs_with`] over the tools not hidden, then the unlocked hidden ones at the end, whole, in
    /// the order their skills were unlocked.
    pub fn specs_unlocked(&self, compact: bool, mcp_tokens: Option<u64>, unlocked: &[String]) -> Vec<ToolSpec> {
        let gates = self.gates();
        if gates.is_empty() {
            return self.specs_with(compact, mcp_tokens);
        }
        let mut specs = self.without_gated().specs_with(compact, mcp_tokens);
        let mut done: HashSet<&str> = HashSet::new();
        for skill in unlocked {
            for (name, by) in &gates {
                if by.iter().any(|s| s.eq_ignore_ascii_case(skill)) && done.insert(name) {
                    if let Some(t) = self.tools.get(name) {
                        let one = ToolSet { tools: BTreeMap::from([(name.clone(), t.clone())]), ..Default::default() };
                        specs.extend(one.specs_with(compact, None));
                    }
                }
            }
        }
        specs
    }

    /// The tools loading `skill` reveals, as (name, one line), given the skills already `unlocked`.
    pub fn revealed(&self, skill: &str, unlocked: &[String]) -> Vec<(String, String)> {
        self.gates()
            .into_iter()
            .filter(|(_, by)| by.iter().any(|s| s.eq_ignore_ascii_case(skill)) && !open(by, unlocked))
            .map(|(name, _)| {
                let line = self.tools.get(&name).map(|t| t.spec().description).unwrap_or_default();
                let line = line.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
                (name, line.chars().take(100).collect())
            })
            .collect()
    }

    /// The block a `skill` result ends with when it revealed tools; empty when it revealed none.
    pub fn reveal_note(&self, skill: &str, unlocked: &[String]) -> String {
        let r = self.revealed(skill, unlocked);
        if r.is_empty() {
            return String::new();
        }
        let lines: Vec<String> = r.iter().map(|(n, l)| format!("- {n} — {l}")).collect();
        format!("\n\nMCP tools now available:\n{}", lines.join("\n"))
    }

    /// The skills (by their name) whose successful `skill` calls are in `messages` and that claim hidden tools,
    /// in the order they were loaded: what a resumed session unlocks again.
    pub fn unlocked_from(&self, messages: &[Message]) -> Vec<String> {
        let gates = self.gates();
        let (Some(tool), false) = (self.tools.get("skill"), gates.is_empty()) else { return Vec::new() };
        let mut pending: HashMap<&str, String> = HashMap::new();
        let mut out: Vec<String> = Vec::new();
        for m in messages {
            for p in &m.content {
                match p {
                    Part::ToolCall { id, name, args } if name == "skill" => {
                        let skill = args.get("name").and_then(|n| n.as_str()).and_then(|n| tool.named_skill(n));
                        if let Some(s) =
                            skill.filter(|s| gates.values().any(|by| open(by, std::slice::from_ref(&s.name))))
                        {
                            pending.insert(id, s.name.clone());
                        }
                    }
                    Part::ToolResult { call_id, is_error: false, .. } => {
                        if let Some(s) = pending.remove(call_id.as_str()) {
                            if !out.contains(&s) {
                                out.push(s);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use serde_json::{json, Value};

    use super::*;
    use crate::skills::Skill;
    use crate::tool::{Tool, ToolContext, ToolKind, ToolOutput};

    struct Mcp(&'static str, &'static str);
    #[async_trait]
    impl Tool for Mcp {
        fn name(&self) -> &str {
            self.0
        }
        fn spec(&self) -> ToolSpec {
            ToolSpec {
                name: self.0.into(),
                description: "Does a thing.\nMore.".into(),
                parameters: json!({"type":"object"}),
            }
        }
        fn server(&self) -> Option<&str> {
            Some(self.1)
        }
        fn kind(&self) -> ToolKind {
            ToolKind::Read
        }
        fn summary(&self, _: &Value) -> String {
            self.0.into()
        }
        async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
            ToolOutput::ok("")
        }
    }

    struct Plain(&'static str);
    #[async_trait]
    impl Tool for Plain {
        fn name(&self) -> &str {
            self.0
        }
        fn spec(&self) -> ToolSpec {
            ToolSpec { name: self.0.into(), description: "x".into(), parameters: json!({"type":"object"}) }
        }
        fn kind(&self) -> ToolKind {
            ToolKind::Read
        }
        fn summary(&self, _: &Value) -> String {
            self.0.into()
        }
        async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
            ToolOutput::ok("")
        }
    }

    struct SkillStub(Vec<Skill>);
    #[async_trait]
    impl Tool for SkillStub {
        fn name(&self) -> &str {
            "skill"
        }
        fn spec(&self) -> ToolSpec {
            ToolSpec { name: "skill".into(), description: "x".into(), parameters: json!({"type":"object"}) }
        }
        fn skill_mcp(&self) -> Vec<(String, Vec<String>)> {
            self.0.iter().filter(|s| !s.mcp.is_empty()).map(|s| (s.name.clone(), s.mcp.clone())).collect()
        }
        fn named_skill(&self, name: &str) -> Option<&Skill> {
            crate::skills::find(&self.0, name)
        }
        fn kind(&self) -> ToolKind {
            ToolKind::Read
        }
        fn summary(&self, _: &Value) -> String {
            "skill".into()
        }
        async fn run(&self, _: Value, _: &ToolContext) -> ToolOutput {
            ToolOutput::ok("")
        }
    }

    fn skill(name: &str, mcp: &[&str]) -> Skill {
        Skill {
            name: name.into(),
            description: "d".into(),
            dir: "/x".into(),
            allowed_tools: vec![],
            mcp: mcp.iter().map(|s| s.to_string()).collect(),
            source: String::new(),
        }
    }

    fn set() -> ToolSet {
        ToolSet::new()
            .with(Arc::new(Plain("read")))
            .with(Arc::new(Mcp("mcp__x__post", "x")))
            .with(Arc::new(Mcp("mcp__x__zeta", "x")))
            .with(Arc::new(Mcp("mcp__y__one", "y")))
            .with(Arc::new(Mcp("mcp__free__ping", "free")))
            .with(Arc::new(SkillStub(vec![skill("tweet", &["x"]), skill("one", &["mcp__y__one"])])))
    }

    fn names(s: Vec<ToolSpec>) -> Vec<String> {
        s.into_iter().map(|s| s.name).collect()
    }

    #[test]
    fn claimed_tools_are_hidden_until_their_skill_is_loaded_and_unclaimed_ones_stay() {
        let set = set();
        let before = names(set.specs_unlocked(false, None, &[]));
        assert_eq!(before, ["mcp__free__ping", "read", "skill"]);
        let after = names(set.specs_unlocked(false, None, &["tweet".into()]));
        assert_eq!(after, ["mcp__free__ping", "read", "skill", "mcp__x__post", "mcp__x__zeta"]);
    }

    #[test]
    fn the_list_before_an_unlock_is_a_byte_identical_prefix_of_the_list_after() {
        let set = set();
        let ser = |u: &[String]| -> Vec<String> {
            set.specs_unlocked(false, None, u).iter().map(|s| serde_json::to_string(s).unwrap()).collect()
        };
        let a = ser(&[]);
        let b = ser(&["tweet".into()]);
        let c = ser(&["tweet".into(), "one".into()]);
        assert_eq!(b[..a.len()], a[..]);
        assert_eq!(c[..b.len()], b[..]);
        assert!(c.last().unwrap().contains("mcp__y__one"));
    }

    #[test]
    fn a_call_before_the_unlock_names_the_skill_to_load() {
        let set = set();
        assert_eq!(set.locked_by("mcp__x__post", &[]).as_deref(), Some("tweet"));
        assert_eq!(set.locked_by("mcp__x__post", &["tweet".into()]), None);
        assert_eq!(set.locked_by("mcp__free__ping", &[]), None);
        assert_eq!(set.locked_by("read", &[]), None);
    }

    #[test]
    fn the_skill_result_names_the_tools_it_reveals_once() {
        let set = set();
        let note = set.reveal_note("tweet", &[]);
        assert!(note.contains("MCP tools now available:"), "{note}");
        assert!(note.contains("- mcp__x__post — Does a thing."), "{note}");
        assert!(set.reveal_note("tweet", &["tweet".into()]).is_empty());
        assert!(set.reveal_note("unrelated", &[]).is_empty());
    }

    #[test]
    fn a_resumed_history_unlocks_the_skills_it_loaded_successfully() {
        let set = set();
        let call = |id: &str, n: &str| {
            Message::new(crate::message::Role::Assistant, vec![Part::tool_call(id, "skill", json!({"name": n}))])
        };
        let res = |id: &str, err: bool| Message::tool_results(vec![Part::tool_result(id, "ok", err)]);
        let h = vec![call("1", "one"), res("1", true), call("2", "tweet"), res("2", false)];
        assert_eq!(set.unlocked_from(&h), ["tweet"]);
    }
}
