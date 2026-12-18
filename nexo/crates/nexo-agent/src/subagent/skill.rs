use super::*;
use nexo_core::skills::Skill;

impl Run {
    /// Return metadata, not bytes. Only the caller may read the checked file, through
    /// the no-follow opener; a read-hook rewrite cannot redirect a catalogue entry.
    pub(super) async fn worker_skill(
        &self,
        id: &str,
        tool: &dyn Tool,
        args: &Value,
        ctx: &ToolContext,
    ) -> Result<Skill, (String, Why)> {
        let deny = |s: &str| (s.to_owned(), Why::denied("rule"));
        let asked = args["name"].as_str();
        // A skill created after startup is missing from the frozen catalogue. Same lookup as the
        // skill tool, including its user-folder flag (false when hermetic). Not added to the catalogue.
        let mut skill = asked
            .and_then(|n| tool.named_skill(n))
            .cloned()
            .or_else(|| {
                let user = tool.skill_user_dirs()?;
                nexo_core::skills::rediscover_find(&ctx.cwd, user, asked?)
            })
            .ok_or_else(|| deny("unknown skill"))?;
        if skill.source == "builtin" {
            return Ok(skill);
        }
        let read = self
            .tools
            .get("read")
            .filter(|r| r.kind() == ToolKind::Read)
            .ok_or_else(|| deny("filesystem skill requires the worker's read tool"))?;
        let original = skill.file();
        let mut paths = vec![original];
        if let Some(checkout) = &self.checkout {
            if matches!(skill.source.as_str(), ".nexo/skills" | ".agents/skills" | ".claude/skills") {
                let root = nexo_core::paths::canonical(checkout).map_err(|_| deny("cannot resolve worker checkout"))?;
                let rel =
                    skill.dir.strip_prefix(root).map_err(|_| deny("project skill is not in the launch checkout"))?;
                let worker_dir = ctx.cwd.join(rel);
                let worker_file = worker_dir.join("SKILL.md");
                match std::fs::symlink_metadata(&worker_file) {
                    Ok(_) => {
                        skill.dir = worker_dir;
                        paths.push(worker_file);
                    }
                    // Never hand an isolated worker the original checkout's skill folder.
                    // Untracked or ignored skills are absent from fresh worktrees; copying
                    // their resources safely would require separately authorizing each one.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        return Err(deny("project skill is unavailable in the worker worktree; commit it or run without worktree isolation"));
                    }
                    Err(_) => return Err(deny("cannot inspect worker skill file")),
                }
            }
        }
        for (i, path) in paths.iter().enumerate() {
            let path = path
                .to_str()
                .filter(|s| path.is_absolute() && s.trim() == *s)
                .ok_or_else(|| deny("invalid skill path"))?;
            let a = json!({"path": path});
            if let Some(h) = &self.host {
                let o = h.hook("pre_tool", "read", self.fields("read", &a)).await;
                if o.blocked.is_some() || o.updated_input.is_some_and(|u| u != a) {
                    return Err(("skill read blocked or redirected by hook".into(), Why::denied("hook")));
                }
                let verdict = h
                    .permit(&format!("{id}.read{i}"), &self.profile.name, read.as_ref(), &a, &ctx.cancel, o.decision)
                    .await;
                let (status, why) = match &verdict {
                    Ok(w) => ("allowed", *w),
                    Err((_, w)) => ("denied", *w),
                };
                h.audit(AuditCall {
                    tool: "read",
                    args: &a,
                    summary: "authorize skill file",
                    why,
                    status,
                    duration_ms: 0,
                })
                .await;
                verdict.map_err(|(_, w)| ("skill read permission denied".into(), w))?;
            } else if !self.profile.read_only
                || {
                    let base = if i == 0 { self.checkout.as_ref().unwrap_or(&ctx.cwd) } else { &ctx.cwd };
                    !Path::new(path).starts_with(
                        nexo_core::paths::canonical(base).map_err(|_| deny("cannot resolve worker directory"))?,
                    ) || outside(&a, base).is_some()
                }
                || ctx.check.as_ref().is_some_and(|c| c("read", ToolKind::Read, &a) != nexo_core::tool::Check::Allow)
            {
                return Err(deny("skill read is not permitted inside this worker"));
            }
        }
        Ok(skill)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_core::model_client::ModelClient;

    struct Mute;
    #[async_trait]
    impl ModelClient for Mute {
        async fn stream(
            &self,
            _: &nexo_core::config::ProviderConfig,
            _: &nexo_core::provider::ModelRequest,
            _: u32,
        ) -> Result<nexo_core::provider::EventStream, nexo_core::error::ProviderError> {
            Err(nexo_core::error::ProviderError::new(nexo_core::error::ErrorKind::Other, "mute"))
        }
    }

    fn run() -> Run {
        Run {
            client: Arc::new(Mute),
            target: Target::new("p", nexo_core::config::ProviderConfig::default(), "m"),
            provider: None,
            model: None,
            effort: None,
            checkout: None,
            skill: None,
            tools: ToolSet::new().with(Arc::new(nexo_tools::read::Read)),
            profile: builtin().into_iter().find(|p| p.name == "explore").unwrap(),
            host: None,
            claims: Default::default(),
            label: String::new(),
            id: String::new(),
            sub: None,
            context: None,
            max_tokens: 128,
            report_tokens: brief::REPORT_TOKENS,
            bound_node: None,
            lease: None,
            lane: None,
        }
    }

    #[tokio::test]
    async fn worker_skill_loads_a_skill_created_after_the_snapshot() {
        let d = tempfile::tempdir().unwrap();
        let cwd = nexo_core::paths::canonical(d.path()).unwrap();
        std::fs::create_dir_all(cwd.join(".git")).unwrap();
        let tool = nexo_tools::skill::tool_with(nexo_core::skills::discover(&cwd, false), false).unwrap();
        assert_eq!(tool.skill_user_dirs(), Some(false));
        assert!(tool.named_skill("laterx").is_none());
        let sk = cwd.join(".nexo/skills/laterx");
        std::fs::create_dir_all(&sk).unwrap();
        std::fs::write(sk.join("SKILL.md"), "---\nname: laterx\ndescription: Late one\n---\nLate body.\n").unwrap();
        let worker = run();
        let ctx = ToolContext::new(cwd);
        let missing = worker.worker_skill("id", tool.as_ref(), &json!({"name": "no-such-skill"}), &ctx).await;
        assert_eq!(missing.unwrap_err().0, "unknown skill");
        let loaded = worker.worker_skill("id", tool.as_ref(), &json!({"name": "laterx"}), &ctx).await.unwrap();
        let body = loaded.instructions("").unwrap();
        assert!(body.contains("Late body."), "{body}");
        assert!(tool.named_skill("laterx").is_none(), "a late skill stays out of the catalogue");
        let read = Arc::new(nexo_tools::read::Read);
        let closed = worker.worker_skill("id", read.as_ref(), &json!({"name": "laterx"}), &ctx).await;
        assert_eq!(closed.unwrap_err().0, "unknown skill");
    }
}
