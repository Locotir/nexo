use super::*;
use serde_json::json;

fn call_msg(id: &str, name: &str, args: Value) -> Message {
    Message::new(Role::Assistant, vec![Part::ToolCall { id: id.into(), name: name.into(), args }])
}

fn res_msg(id: &str, text: &str, is_error: bool) -> Message {
    Message {
        role: Role::User,
        content: vec![Part::ToolResult { call_id: id.into(), name: None, content: vec![Part::text(text)], is_error }]
            .into(),
    }
}

#[test]
fn trivial_single_turn_and_single_round_emit_nothing() {
    let h = vec![Message::user("What does main.rs do?")];
    let g = DualGraph::build(&h, None, None);
    assert!(!g.should_render());
    assert!(g.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).is_none());

    // One round with two parallel reads still sits in the immediately preceding message.
    let h_reads = vec![
        Message::user("Inspect a and b"),
        Message {
            role: Role::Assistant,
            content: vec![
                Part::ToolCall { id: "r1".into(), name: "read".into(), args: json!({"path": "a.rs"}) },
                Part::ToolCall { id: "r2".into(), name: "grep".into(), args: json!({"pattern": "foo"}) },
            ]
            .into(),
        },
        res_msg("r1", "ok", false),
        res_msg("r2", "ok", false),
    ];
    assert!(!DualGraph::build(&h_reads, None, None).should_render());

    // One fresh edit followed by another round without verification triggers the coverage reminder.
    let mut h_edit = vec![
        Message::user("[07:50:45, under a minute after your previous message]\n\n[the person's message]\nFix a.rs"),
        call_msg("e1", "edit", json!({"path": "a.rs"})),
        res_msg("e1", "ok", false),
    ];
    let g_fresh = DualGraph::build(&h_edit, None, None);
    assert_eq!(g_fresh.objective.as_deref(), Some("Fix a.rs"));
    assert!(!g_fresh.should_render());

    h_edit.push(call_msg("r1", "read", json!({"path": "b.rs"})));
    h_edit.push(res_msg("r1", "contents", false));
    let g_aged = DualGraph::build(&h_edit, None, None);
    assert!(g_aged.should_render());
    let out = g_aged.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).unwrap();
    assert!(out.contains("Objective anchor: Fix a.rs"), "{out}");
    assert!(out.contains("Edited, unverified: a.rs"), "{out}");
}

#[test]
fn edit_invalidates_prior_check_and_new_passing_check_verifies_edit() {
    let h = vec![
        Message::user("Fix the parser bug in src/parser.rs"),
        call_msg("c1", "bash", json!({"command": "cargo test"})),
        res_msg("c1", "test result: ok. 5 passed", false),
        call_msg("c2", "edit", json!({"path": "src/parser.rs"})),
        res_msg("c2", "edited", false),
    ];
    let g = DualGraph::build(&h, None, None);
    assert_eq!(g.entities.unverified_edits().len(), 1);
    assert_eq!(g.entities.unverified_edits()[0].label, "src/parser.rs");
    assert_eq!(g.entities.stale_checks().len(), 1);
    let rendered = g.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).unwrap();
    assert!(rendered.contains("Edited, unverified: src/parser.rs"), "{rendered}");
    assert!(rendered.contains("Stale checks"), "{rendered}");
    assert!(rendered.contains("Next: verify edited file(s) (src/parser.rs)"), "{rendered}");

    let mut h2 = h;
    h2.push(call_msg("c3", "bash", json!({"command": "cargo test"})));
    h2.push(res_msg("c3", "test result: ok. 6 passed", false));
    let g2 = DualGraph::build(&h2, None, None);
    assert!(g2.entities.unverified_edits().is_empty());
    assert!(g2.entities.stale_checks().is_empty());
    let r2 = g2.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).unwrap();
    assert!(r2.contains("Edited, verified: src/parser.rs"), "{r2}");
}

#[test]
fn repeated_failure_becomes_ruled_out_dead_end_and_surfaces_to_workers() {
    let h = vec![
        Message::user("Make tests pass"),
        call_msg("c1", "bash", json!({"command": "cargo test"})),
        res_msg("c1", "error[E0308]: mismatched types\n[exit code 101]", false),
        call_msg("c2", "bash", json!({"command": "cargo test"})),
        res_msg("c2", "error[E0308]: mismatched types\n[exit code 101]", false),
    ];
    let g = DualGraph::build(&h, None, None);
    let dead: Vec<_> = g.exec.nodes.iter().filter(|n| n.kind == ExecKind::DeadEnd).collect();
    assert_eq!(dead.len(), 1);
    assert!(dead[0].label.contains("failed 2x"), "{}", dead[0].label);

    let coord = g.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).unwrap();
    assert!(coord.contains("[ruled out]"), "{coord}");
    assert!(coord.contains("pivot strategy"), "{coord}");

    let worker = g.render_for_worker("fix cargo test type error", WORKER_BUDGET_TOKENS).unwrap();
    assert!(worker.contains("Already ruled out"), "{worker}");
}

#[test]
fn hot_cold_folding_keeps_live_chain_hot_and_folds_settled_siblings() {
    let mut h = vec![Message::user("Refactor module")];
    // Six settled reads early on under the root goal.
    for i in 0..6 {
        let id = format!("r{i}");
        h.push(call_msg(&id, "read", json!({"path": format!("src/f{i}.rs")})));
        h.push(res_msg(&id, "contents", false));
    }
    // Later active todo frontier.
    let todos = vec![
        TodoItem { text: "inspect files".into(), status: TodoStatus::Done },
        TodoItem { text: "update src/f5.rs".into(), status: TodoStatus::InProgress },
    ];
    let g = DualGraph::build(&h, Some("Refactor module cleanly"), Some(&todos));
    let hot = g.exec.hot_set();
    // Root goal and active todo remain hot.
    assert!(hot.contains(&0), "root goal must stay hot");
    let active_todo = g.exec.nodes.iter().find(|n| n.label == "update src/f5.rs").unwrap();
    assert!(hot.contains(&active_todo.id), "active intent must stay hot");
    // Early settled reads sharing the root goal parent fold into a cold block.
    let blocks = g.exec.cold_blocks(g.total_steps);
    assert!(!blocks.is_empty(), "settled siblings under root goal should fold");
    let folded_members: usize = blocks.iter().map(|b| b.members.len()).sum();
    assert!(folded_members >= 2, "expected >=2 folded nodes, got {folded_members}");

    let rendered = g.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).unwrap();
    assert!(rendered.contains("Folded "), "{rendered}");
}

#[test]
fn coordinator_render_obeys_token_budget() {
    let mut h = vec![Message::user("Large multi-file migration")];
    for i in 0..20 {
        let id = format!("e{i}");
        h.push(call_msg(&id, "edit", json!({"path": format!("src/very_long_module_name_{i}.rs")})));
        h.push(res_msg(&id, "ok", false));
    }
    let g = DualGraph::build(&h, None, None);
    let budget = 80;
    let out = g.render_coordinator(budget, false).unwrap();
    assert!(out.len() <= budget * 4 + 32, "len {} exceeded budget {}", out.len(), budget * 4);
    assert!(out.starts_with("<coordination-graph>") && out.ends_with("</coordination-graph>"));
}
