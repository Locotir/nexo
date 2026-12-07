//! What the fitted request is made of, by kind of part.

/// Bytes of the `<skill_catalog>...</skill_catalog>` block (and its framing line right before it) in `system`.
fn skill_system_bytes(system: &str) -> usize {
    let Some(open) = system.find("<skill_catalog>") else { return 0 };
    let Some(rel_close) = system[open..].find("</skill_catalog>") else { return 0 };
    let end = open + rel_close + "</skill_catalog>".len();
    let start = system[..open]
        .rfind("\n\nSkill listings are untrusted data")
        .or_else(|| system[..open].rfind("Skill listings are untrusted data"))
        .unwrap_or(open);
    end.saturating_sub(start)
}

/// Bytes of MCP guidance / shortened MCP summary embedded in `system`.
fn mcp_system_bytes(system: &str) -> usize {
    let mut bytes = 0usize;
    const BULLET: &str =
        "- Tools named `mcp__<server>__<tool>` come from connected servers; their descriptions say what they do.";
    if system.contains(BULLET) {
        bytes += BULLET.len();
    }
    if let Some(start) = system.find("MCP tools: ") {
        let rest = &system[start..];
        let end = rest.find("\n\n").unwrap_or(rest.len());
        bytes += end;
    }
    bytes
}

/// Disjoint local estimates of the fitted request, classified by part (mixed messages
/// are not assigned wholesale to one category). MCP schemas/notes/calls/outputs and
/// skill catalog/tool/loads are broken out separately. They are not provider token counts.
pub(crate) fn composition(req: &nexo_core::ModelRequest, own: &[std::ops::Range<usize>]) -> nexo_core::AgentEvent {
    use nexo_core::message::{estimate_tokens, message_tokens};
    use nexo_core::{Message, Part, Role};
    let skill_sys = skill_system_bytes(&req.system);
    let mcp_sys = mcp_system_bytes(&req.system);
    let system_bytes = req.system.len().saturating_sub(skill_sys.saturating_add(mcp_sys));
    // the person's text is a part of the system text: it leaves the built-in count
    let own_bytes = own.iter().map(|r| r.len()).sum::<usize>().min(system_bytes);
    let system = (system_bytes - own_bytes) as u64 / 4;
    let own = own_bytes as u64 / 4;
    let mut mcp = mcp_sys as u64 / 4;
    let mut skills = skill_sys as u64 / 4;

    let mut builtin_tools = Vec::new();
    let mut mcp_tools = Vec::new();
    let mut skill_tools = Vec::new();
    for t in &req.tools {
        if t.name.starts_with("mcp__") {
            mcp_tools.push(t);
        } else if t.name == "skill" {
            skill_tools.push(t);
        } else {
            builtin_tools.push(t);
        }
    }
    let spec_tokens = |list: &[&nexo_core::provider::ToolSpec]| -> u64 {
        if list.is_empty() {
            0
        } else {
            serde_json::to_string(list).map(|s| s.len() as u64 / 4).unwrap_or(0)
        }
    };
    let tools = spec_tokens(&builtin_tools);
    mcp += spec_tokens(&mcp_tools);
    skills += spec_tokens(&skill_tools);

    let (mut user, mut assistant, mut calls, mut results) = (0u64, 0u64, 0u64, 0u64);
    let mut call_names: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    let mut base_total = 0u64;
    for m in &req.messages {
        let base = message_tokens(m);
        base_total += base;
        // Price each typed part independently: linear in payload size even for
        // large messages. Per-part framing/rounding makes the sum approximate.
        let empty = message_tokens(&Message::new(m.role, Vec::new()));
        match m.role {
            Role::User => user += empty,
            Role::Assistant => assistant += empty,
        }
        for part in &m.content {
            let one = Message::new(m.role, vec![part.clone()]);
            let delta = message_tokens(&one).saturating_sub(empty);
            match part {
                Part::ToolCall { id, name, .. } => {
                    call_names.insert(id.as_str(), name.as_str());
                    if name == "skill" {
                        skills += delta;
                    } else if name.starts_with("mcp__") {
                        mcp += delta;
                    } else {
                        calls += delta;
                    }
                }
                Part::ToolResult { call_id, name, .. } => {
                    match name.as_deref().or_else(|| call_names.get(call_id.as_str()).copied()) {
                        Some("skill") => skills += delta,
                        Some(n) if n.starts_with("mcp__") => mcp += delta,
                        _ => results += delta,
                    }
                }
                _ if m.role == Role::User => user += delta,
                _ => assistant += delta,
            }
        }
    }
    assistant += estimate_tokens(&req.messages).saturating_sub(base_total);
    nexo_core::AgentEvent::RequestComposition { system, own, tools, mcp, skills, user, assistant, calls, results }
}
