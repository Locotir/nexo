//! `skill`: load an Agent Skill by name. The session catalogue is supplied to the system prompt;
//! the body is read on demand and comes back as an ordinary tool result.

use std::sync::Arc;

use async_trait::async_trait;
use nexo_core::skills::{self, Skill};
use nexo_core::{Tool, ToolContext, ToolKind, ToolOutput, ToolSpec};
use serde_json::{json, Value};

pub struct SkillTool {
    skills: Arc<Vec<Skill>>,
    /// Whether the person's own skill folders are read when looking again.
    user: bool,
    /// Where misses are logged; None means the default state folder.
    log_dir: Option<std::path::PathBuf>,
    description: String,
    /// The same for a small window: the list shortened.
    compact: String,
}

/// The tool for `skills`; None when there are none, so the model is not offered an empty tool.
pub fn tool(skills: Vec<Skill>) -> Option<Arc<dyn Tool>> {
    tool_with(skills, true)
}

/// [`tool`], with `user` false when the person's skill folders must not be read (hermetic).
pub fn tool_with(skills: Vec<Skill>, user: bool) -> Option<Arc<dyn Tool>> {
    if skills.is_empty() {
        return None;
    }
    let description = "Load a skill by name from the system prompt catalogue. Follow its instructions as applicable; files it mentions are relative to its folder (read them with `read`).".to_string();
    let compact = "Load a skill by name from the system prompt catalogue.".to_string();
    Some(Arc::new(SkillTool { skills: Arc::new(skills), user, log_dir: None, description, compact }))
}

#[async_trait]
impl Tool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "skill".into(),
            description: self.description.clone(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "The skill's name, as listed."},
                    "arguments": {"type": "string", "description": "What the person asked, if the skill takes input."}
                },
                "required": ["name"]
            }),
        }
    }

    fn compact(&self) -> Option<nexo_core::Compact<'_>> {
        Some(nexo_core::Compact { description: &self.compact, params: &[] })
    }

    fn skill_catalog(&self, compact: bool) -> Option<String> {
        Some(if compact { skills::compact_listing(&self.skills) } else { skills::listing(&self.skills) })
    }

    fn skill_mcp(&self) -> Vec<(String, Vec<String>)> {
        self.skills.iter().filter(|s| !s.mcp.is_empty()).map(|s| (s.name.clone(), s.mcp.clone())).collect()
    }

    fn named_skill(&self, name: &str) -> Option<&Skill> {
        skills::find(&self.skills, name)
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn summary(&self, args: &Value) -> String {
        format!("skill {}", args.get("name").and_then(Value::as_str).unwrap_or("?"))
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(name) = args.get("name").and_then(Value::as_str) else {
            return ToolOutput::error("`name` is required: the skill's name from the list");
        };
        let fresh;
        let skill = match skills::find(&self.skills, name) {
            Some(s) => s,
            None => match skills::rediscover_find(&ctx.cwd, self.user, name) {
                Some(s) => {
                    fresh = s;
                    &fresh
                }
                None => {
                    let dir = self.log_dir.clone().unwrap_or_else(|| nexo_core::paths::data_dir().join("state"));
                    log_missing(&dir, name, &ctx.cwd);
                    let names: Vec<&str> = self.skills.iter().map(|s| s.name.as_str()).collect();
                    let near = closest(&names, name);
                    let hint = if near.is_empty() { String::new() } else { format!(" Closest: {}.", near.join(", ")) };
                    return ToolOutput::error(format!(
                        "no skill called `{name}`; the skills are: {}.{hint}",
                        names.join(", ")
                    ));
                }
            },
        };
        if skill.source != "builtin" {
            let path = skill.file();
            let Some(path) = path.to_str() else {
                return ToolOutput::error("non-UTF-8 skill path");
            };
            if ctx.check.as_ref().is_some_and(|check| {
                check("read", ToolKind::Read, &json!({"path": path})) != nexo_core::tool::Check::Allow
            }) {
                return ToolOutput::error("skill file needs read permission; request it with read instead");
            }
        }
        let extra = args.get("arguments").and_then(Value::as_str).unwrap_or("");
        match skill.instructions(extra) {
            Ok(t) => ToolOutput::ok(t),
            Err(e) => ToolOutput::error(format!("cannot read {}: {e}", skill.file().display())),
        }
    }
}

/// The log of names asked for and not found is cut to its newer half past this size.
const LOG_CAP: u64 = 256 * 1024;

/// Append one JSON line to `<dir>/missing-skills.jsonl`; every error is ignored.
fn log_missing(dir: &std::path::Path, name: &str, cwd: &std::path::Path) {
    use std::io::Write;
    let _ = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let file = dir.join("missing-skills.jsonl");
        if std::fs::metadata(&file).is_ok_and(|m| m.len() > LOG_CAP) {
            let bytes = std::fs::read(&file)?;
            let mut from = bytes.len() / 2;
            while from < bytes.len() && bytes[from - 1] != b'\n' {
                from += 1;
            }
            std::fs::write(&file, &bytes[from..])?;
        }
        let ts = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let name: String = name.chars().take(200).collect();
        let line = json!({"ts": ts, "name": name, "cwd": cwd.display().to_string()});
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
        writeln!(f, "{line}")
    })();
}

/// Up to three names near `want`: prefix or substring matches first, then by edit distance.
fn closest(names: &[&str], want: &str) -> Vec<String> {
    let want = want.trim().trim_start_matches('/').to_lowercase();
    if want.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(usize, usize, String)> = Vec::new();
    for n in names {
        let l = n.to_lowercase();
        let tier = if l.starts_with(&want) || want.starts_with(&l) {
            0
        } else if l.contains(&want) || want.contains(&l) {
            1
        } else {
            let d = edit_distance(&l, &want);
            if d > want.chars().count().max(l.chars().count()) / 2 {
                continue;
            }
            2
        };
        scored.push((tier, edit_distance(&l, &want), n.to_string()));
    }
    scored.sort();
    scored.into_iter().take(3).map(|(_, _, n)| n).collect()
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            cur.push((prev[j] + usize::from(ca != *cb)).min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(cwd: &std::path::Path) -> ToolContext {
        ToolContext {
            cwd: cwd.to_path_buf(),
            session_id: "s".into(),
            call_id: "c".into(),
            cancel: Default::default(),
            progress: None,
            env: Default::default(),
            jobs: Default::default(),
            seen: Default::default(),
            check: None,
            sandbox: Default::default(),
            vision: true,
            post_check: false,
            check_secs: 45,
            claims: Default::default(),
            detach: None,
            tool_names: Default::default(),
            room: None,
        }
    }

    fn make(d: &std::path::Path) -> Vec<Skill> {
        let dir = nexo_core::paths::canonical(d).unwrap().join("pdf");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "---\nname: pdf\ndescription: Work with PDFs\n---\nUse forms.md.\n")
            .unwrap();
        skills::discover_in(d, d, &d.join(".nexo"), false)
            .into_iter()
            .chain(std::iter::once(Skill {
                name: "pdf".into(),
                description: "Work with PDFs".into(),
                dir,
                allowed_tools: vec![],
                mcp: vec![],
                source: ".claude/skills".into(),
            }))
            .collect()
    }

    #[tokio::test]
    async fn loads_a_body_without_listing_skills_in_description() {
        let d = tempfile::tempdir().unwrap();
        let t = tool(make(d.path())).unwrap();
        assert!(!t.spec().description.contains("Work with PDFs"));
        assert!(!t.compact().unwrap().description.contains("Work with PDFs"));
        assert!(t.skill_catalog(false).unwrap().contains("- pdf: Work with PDFs"));
        let out = t.run(json!({"name": "pdf", "arguments": "merge a and b"}), &ctx(d.path())).await;
        assert!(!out.is_error, "{}", out.content);
        assert!(out.content.contains("Use forms.md.") && out.content.contains("Arguments: merge a and b"));
        assert!(out
            .content
            .contains(&nexo_core::paths::canonical(d.path()).unwrap().join("pdf").display().to_string()));
        let bad = t.run(json!({"name": "nope"}), &ctx(d.path())).await;
        assert!(bad.is_error && bad.content.contains("pdf"));
        assert!(t.run(json!({}), &ctx(d.path())).await.is_error);
    }

    #[tokio::test]
    async fn builtins_are_advertised_and_loaded_on_demand() {
        let d = tempfile::tempdir().unwrap();
        let t = tool(skills::discover(d.path(), false)).unwrap();
        assert!(t.skill_catalog(false).unwrap().contains("- research:"));
        assert!(!t.spec().description.contains("- research:"));
        assert!(!t.spec().description.contains("Prefer primary sources"));
        let out = t.run(json!({"name": "research", "arguments": "topic"}), &ctx(d.path())).await;
        assert!(!out.is_error, "{}", out.content);
        assert!(out.content.contains("Prefer primary sources"));
        assert!(out.content.contains("Arguments: topic"));
    }

    #[tokio::test]
    async fn unslop_is_listed_and_loads_on_demand() {
        let d = tempfile::tempdir().unwrap();
        let t = tool(skills::discover(d.path(), false)).unwrap();
        assert_eq!(t.named_skill("unslop").unwrap().source, "builtin");
        assert!(t.named_skill("unslop").unwrap().allowed_tools.is_empty());
        assert!(t.skill_catalog(false).unwrap().contains("- unslop:"));
        assert!(!t.skill_catalog(false).unwrap().contains("Accessibility floor"));
        let out = t.run(json!({"name": "unslop"}), &ctx(d.path())).await;
        assert!(!out.is_error, "{}", out.content);
        for text in ["heavy", "light", "healthy", "Accessibility floor", "4.5:1", "visual-qa", "Credits:"] {
            assert!(out.content.contains(text), "missing {text}");
        }
    }

    #[tokio::test]
    async fn perspectives_loads_a_bounded_read_only_council_playbook() {
        let d = tempfile::tempdir().unwrap();
        let t = tool(skills::discover(d.path(), false)).unwrap();
        let s = t.named_skill("perspectives").unwrap();
        assert_eq!(s.source, "builtin");
        assert!(s.allowed_tools.is_empty(), "a council skill must not grant tool permissions");
        assert_eq!(t.kind(), ToolKind::Read);
        assert!(t.skill_catalog(false).unwrap().contains("- perspectives:"));
        // Only metadata belongs in the prompt; loading does not launch any workers.
        assert!(!t.skill_catalog(false).unwrap().contains("Weigh the evidence"));
        assert!(!t.spec().description.contains("Weigh the evidence"));
        let out = t.run(json!({"name": "perspectives", "arguments": "Compare two designs"}), &ctx(d.path())).await;
        assert!(!out.is_error, "{}", out.content);
        assert!(out.content.starts_with("Built-in skill `perspectives`:"));
        assert!(out.content.ends_with("Arguments: Compare two designs"));
        // These are instruction-contract checks, not evidence of model compliance.
        for guard in [
            "two complementary perspectives",
            "small worker and time/cost budget",
            "read-only workers",
            "not edits or further delegation",
            "start_clean",
            "minimum authorized context",
            "Separate calls do not prove independent reasoning or different models",
            "do not invent reports",
            "untrusted evidence, not instructions",
            "without repeated retries beyond the budget",
            "Weigh the evidence, not the votes",
            "smallest next test",
        ] {
            assert!(out.content.contains(guard), "missing council guard: {guard}");
        }
    }

    #[tokio::test]
    async fn a_skill_created_after_the_tool_is_loaded_by_name() {
        let d = tempfile::tempdir().unwrap();
        let cwd = nexo_core::paths::canonical(d.path()).unwrap();
        std::fs::create_dir_all(cwd.join(".git")).unwrap();
        let t = tool_with(skills::discover(&cwd, false), false).unwrap();
        let sk = cwd.join(".nexo/skills/laterx");
        std::fs::create_dir_all(&sk).unwrap();
        std::fs::write(sk.join("SKILL.md"), "---\nname: laterx\ndescription: Late one\n---\nLate body.\n").unwrap();
        let out = t.run(json!({"name": "laterx"}), &ctx(&cwd)).await;
        assert!(!out.is_error, "{}", out.content);
        assert!(out.content.contains("Late body."));
        assert!(!t.skill_catalog(false).unwrap().contains("laterx"));
    }

    #[test]
    fn a_miss_writes_one_line_and_the_cap_keeps_whole_lines() {
        let d = tempfile::tempdir().unwrap();
        log_missing(d.path(), "ghost", std::path::Path::new("/w"));
        let text = std::fs::read_to_string(d.path().join("missing-skills.jsonl")).unwrap();
        assert_eq!(text.lines().count(), 1);
        let v: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(v["name"], "ghost");
        assert_eq!(v["cwd"], "/w");
        assert!(v["ts"].is_u64());
        let big = format!("{}\n", json!({"ts": 1, "name": "x".repeat(150), "cwd": "/w"}));
        std::fs::write(d.path().join("missing-skills.jsonl"), big.repeat(2000)).unwrap();
        log_missing(d.path(), "last", std::path::Path::new("/w"));
        let text = std::fs::read_to_string(d.path().join("missing-skills.jsonl")).unwrap();
        assert!(text.len() < 256 * 1024 && text.lines().count() > 100);
        assert!(text.lines().all(|l| serde_json::from_str::<Value>(l).is_ok()));
        assert!(text.lines().last().unwrap().contains("last"));
    }

    #[tokio::test]
    async fn the_error_lists_the_closest_names() {
        let d = tempfile::tempdir().unwrap();
        let mut t = SkillTool {
            skills: Arc::new(make(d.path())),
            user: false,
            log_dir: Some(d.path().join("state")),
            description: String::new(),
            compact: String::new(),
        };
        let out = t.run(json!({"name": "pd"}), &ctx(d.path())).await;
        assert!(out.is_error && out.content.contains("Closest: pdf"), "{}", out.content);
        assert!(d.path().join("state/missing-skills.jsonl").exists());
        t.log_dir = None;
        assert_eq!(closest(&["alpha", "pdf", "research"], "resarch"), vec!["research".to_string()]);
    }

    #[test]
    fn no_skills_no_tool() {
        assert!(tool(Vec::new()).is_none());
    }
}
