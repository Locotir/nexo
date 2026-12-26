use super::*;

// Reference implementation retained to verify exact alignment semantics.
fn legacy_map(history: &History, view: &[Message]) -> Vec<ContextCell> {
    let mut cells: Vec<_> = history
        .iter()
        .enumerate()
        .map(|(i, h)| ContextCell {
            kind: kind(h),
            tokens: history.message_tokens_at(i).max(1),
            state: CellState::Dropped,
            zone: 0,
        })
        .collect();
    let h: Vec<_> = history.iter().collect();
    let (n, m) = (h.len(), view.len());
    // Avoid unbounded quadratic memory for unusually large histories.
    let Some(size) = (n + 1).checked_mul(m + 1).filter(|&s| s <= 2_000_000) else {
        if m > 0 {
            for cell in &mut cells {
                cell.state = CellState::Unknown;
            }
        }
        return cells;
    };
    let state = |i: usize, j: usize| {
        if h[i] == &view[j] {
            Some(CellState::Whole)
        } else if h[i].role == view[j].role
            && h[i].content.iter().any(|p| matches!(p, Part::ToolCall { .. } | Part::ToolResult { .. }))
            && key(h[i]) == key(&view[j])
        {
            Some(CellState::Shrunk)
        } else {
            None
        }
    };
    let idx = |i: usize, j: usize| i * (m + 1) + j;
    let mut pre = vec![0u32; size];
    for i in 0..n {
        for j in 0..m {
            pre[idx(i + 1, j + 1)] =
                pre[idx(i, j + 1)].max(pre[idx(i + 1, j)]).max(pre[idx(i, j)] + u32::from(state(i, j).is_some()));
        }
    }
    let mut post = vec![0u32; size];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            post[idx(i, j)] = post[idx(i + 1, j)]
                .max(post[idx(i, j + 1)])
                .max(post[idx(i + 1, j + 1)] + u32::from(state(i, j).is_some()));
        }
    }
    let best = pre[idx(n, m)];
    let unidentified: Vec<bool> =
        (0..m).map(|j| (0..=n).any(|i| pre[idx(i, j)] + post[idx(i, j + 1)] == best)).collect();
    for i in 0..n {
        let can_skip = (0..=m).any(|j| pre[idx(i, j)] + post[idx(i + 1, j)] == best);
        let mut matched = None;
        let mut conflict = false;
        for j in 0..m {
            if let Some(s) = state(i, j) {
                if pre[idx(i, j)] + 1 + post[idx(i + 1, j + 1)] == best {
                    if matched.is_some_and(|prior| prior != s) {
                        conflict = true;
                    }
                    matched = Some(s);
                }
            }
        }
        cells[i].state = match (can_skip, matched, conflict) {
            (_, None, _) if (0..m).any(|j| unidentified[j] && h[i].role == view[j].role) => CellState::Unknown,
            (_, None, _) => CellState::Dropped,
            (false, Some(s), false) => s,
            _ => CellState::Unknown,
        };
    }
    cells
}

#[test]
fn optimized_matches_reference_for_mixed_and_ambiguous_messages() {
    let messages = [
        Message::user("same"),
        Message::assistant("same"),
        result("a", "long"),
        result("a", "short"),
        result("b", "long"),
        Message::new(Role::User, vec![Part::text("same"), Part::tool_result("a", "nested", false)]),
    ];
    for seed in 0..200 {
        let h: Vec<_> = (0..6).map(|i| messages[(seed * 7 + i * i + i * seed) % messages.len()].clone()).collect();
        let v: Vec<_> = (0..5).map(|i| messages[(seed * 3 + i * 5 + i * seed) % messages.len()].clone()).collect();
        let history = History::new(h);
        assert_eq!(
            map(&history, &v).iter().map(|c| c.state).collect::<Vec<_>>(),
            legacy_map(&history, &v).iter().map(|c| c.state).collect::<Vec<_>>(),
            "seed {seed}"
        );
    }
}

#[test]
#[ignore = "manual performance comparison"]
fn measure_alignment_against_reference() {
    let payload = "x".repeat(128 * 1024);
    let messages: Vec<_> = (0..250).map(|i| result("shared-id", &format!("{payload}{i}"))).collect();
    let view = messages.iter().rev().cloned().collect::<Vec<_>>();
    let history = History::new(messages);
    let start = std::time::Instant::now();
    let old = legacy_map(&history, &view);
    let old_time = start.elapsed();
    let start = std::time::Instant::now();
    let new = map(&history, &view);
    let new_time = start.elapsed();
    assert_eq!(old.iter().map(|c| c.state).collect::<Vec<_>>(), new.iter().map(|c| c.state).collect::<Vec<_>>());
    eprintln!("legacy={old_time:?} optimized={new_time:?}");
}

fn result(id: &str, text: &str) -> Message {
    Message::tool_results(vec![Part::ToolResult {
        call_id: id.into(),
        name: Some("read".into()),
        content: vec![Part::text(text)],
        is_error: false,
    }])
}

#[test]
fn whole_shrunk_and_dropped() {
    let call = Message {
        role: Role::Assistant,
        content: vec![Part::tool_call("c1", "read", serde_json::json!({"path": "a"}))].into(),
    };
    let history = vec![
        Message::user("first question"),
        Message::assistant("an answer"),
        call.clone(),
        result("c1", "a long file ".repeat(50).as_str()),
        Message::user("second question"),
    ];
    let view = vec![call, result("c1", "[curator] read output left out"), Message::user("second question")];
    let states: Vec<_> = map(&History::new(history.clone()), &view).iter().map(|c| (c.kind, c.state)).collect();
    assert_eq!(
        states,
        [
            (CellKind::Request, CellState::Dropped),
            (CellKind::Reply, CellState::Dropped),
            (CellKind::Call, CellState::Whole),
            (CellKind::Output, CellState::Shrunk),
            (CellKind::Request, CellState::Whole),
        ]
    );
}

#[test]
fn the_curators_memory_brings_its_zones() {
    use crate::context::MemoryCell;
    let history = vec![Message::user("a"), Message::assistant("b"), Message::user("c")];
    let zone = |label: &str, active| ContextZone { label: label.into(), active, card: false };
    let cell = |zone, state: &str| MemoryCell { zone, tokens: 5, state: state.into() };
    let mem = Memory {
        zones: vec![zone("anchor", true), zone("other", false), zone("this", true)],
        cells: vec![cell(0, "whole"), cell(1, "recalled"), cell(2, "cut")],
        curated: Vec::new(),
        relation_quotes: None,
        meter: None,
    };
    let (cells, zones) = from_memory(&history, &mem).unwrap();
    assert_eq!(zones.len(), 3);
    let got: Vec<_> = cells.iter().map(|c| (c.kind, c.state, c.zone)).collect();
    assert_eq!(
        got,
        [
            (CellKind::Request, CellState::Whole, 0),
            (CellKind::Reply, CellState::Recalled, 1),
            (CellKind::Request, CellState::Shrunk, 2),
        ]
    );
    // a map of another history is not used
    assert!(from_memory(&history[..2], &mem).is_none());
}

#[test]
fn repeated_tail_and_common_prefix_are_not_confused() {
    let prefix = "x".repeat(40);
    let h = vec![Message::user("again"), Message::assistant("reply"), Message::user("again")];
    let states: Vec<_> = map(&History::new(h.clone()), &h[2..]).iter().map(|c| c.state).collect();
    assert_eq!(states, [CellState::Unknown, CellState::Dropped, CellState::Unknown]);
    let states: Vec<_> = map(&History::new(h.clone()), &h[..2]).iter().map(|c| c.state).collect();
    assert_eq!(states, [CellState::Whole, CellState::Whole, CellState::Dropped]);
    let h = vec![Message::user(format!("{prefix} one"))];
    let view = vec![Message::user(format!("{prefix} two"))];
    assert_eq!(map(&History::new(h), &view)[0].state, CellState::Unknown);
    let h = History::new(vec![Message::user("original")]);
    assert_eq!(map(&h, &[Message::user("completely rewritten")])[0].state, CellState::Unknown);
    assert_eq!(map(&h, &[])[0].state, CellState::Dropped);
}

#[test]
fn excess_and_ambiguous_view_matches_do_not_imply_dropped() {
    let history = History::new(vec![Message::user("A"), Message::user("B")]);
    let view = vec![Message::user("B"), Message::user("B")];
    let states: Vec<_> = map(&history, &view).iter().map(|c| c.state).collect();
    assert_eq!(states, [CellState::Unknown, CellState::Whole]);

    // A view message can also be skipped because matching it would violate order.
    let view = vec![Message::user("B"), Message::user("A")];
    let history = History::new(vec![Message::user("X"), Message::user("A"), Message::user("B")]);
    assert_eq!(map(&history, &view)[0].state, CellState::Unknown);

    // An excess assistant message cannot explain a missing user message.
    let history = History::new(vec![Message::user("A"), Message::assistant("B")]);
    let view = vec![Message::assistant("B"), Message::assistant("B")];
    assert_eq!(map(&history, &view)[0].state, CellState::Dropped);
}

#[test]
fn ambiguous_tool_results_and_size_limit_are_unknown() {
    let h = vec![result("c", "a"), result("c", "a")];
    let view = vec![result("c", "a")];
    let cells = map(&History::new(h.clone()), &view);
    assert!(cells.iter().all(|c| c.state == CellState::Unknown));
    assert!(calls(&h, &cells, &view, 1).iter().all(|(_, m)| *m == CallMark::Unknown));
    let many = vec![Message::user("a"); 1414];
    assert!(map(&History::new(many.clone()), &many).iter().all(|c| c.state == CellState::Unknown));
}

#[test]
fn grouped_results_distinguish_cut_whole_and_ambiguous() {
    let grouped = |a: &str, b: &str| {
        Message::tool_results(vec![Part::tool_result("a", a, false), Part::tool_result("b", b, false)])
    };
    let h = vec![grouped("long", "intact")];
    let view = vec![grouped("short", "intact")];
    let cells = map(&History::new(h.clone()), &view);
    assert_eq!(cells[0].state, CellState::Shrunk);
    assert_eq!(calls(&h, &cells, &view, 0), vec![("a".into(), CallMark::Cut), ("b".into(), CallMark::Sent)]);
    assert_eq!(calls(&h, &cells, &view, 1)[1].1, CallMark::Cached);
    let ambiguous_view = vec![grouped("short", "intact"), grouped("other", "changed")];
    let cells = map(&History::new(h.clone()), &ambiguous_view);
    assert!(calls(&h, &cells, &ambiguous_view, 0).iter().all(|(_, mark)| *mark == CallMark::Unknown));
    let duplicate =
        Message::tool_results(vec![Part::tool_result("a", "long", false), Part::tool_result("a", "intact", false)]);
    let changed =
        Message::tool_results(vec![Part::tool_result("a", "short", false), Part::tool_result("a", "intact", false)]);
    let cells = map(&History::new(vec![duplicate.clone()]), std::slice::from_ref(&changed));
    assert!(calls(&[duplicate], &cells, &[changed], 0).iter().all(|(_, mark)| *mark == CallMark::Unknown));
}

#[test]
fn everything_sent_is_all_whole() {
    let h = vec![Message::user("a"), Message::assistant("b")];
    assert!(map(&History::new(h.clone()), &h).iter().all(|c| c.state == CellState::Whole));
}

#[test]
fn each_call_says_where_its_output_stands() {
    let call = |id: &str| Message {
        role: Role::Assistant,
        content: vec![Part::tool_call(id, "read", serde_json::json!({"path": id}))].into(),
    };
    let history = vec![
        Message::user("q"),
        call("c1"),
        result("c1", "one"),
        call("c2"),
        result("c2", "two"),
        call("c3"),
        result("c3", "three"),
    ];
    // the first three messages repeat the request before, c2 is paid in full, c3 left out
    let view = history[..5].to_vec();
    let cells = map(&History::new(history.clone()), &view);
    let got = calls(&history, &cells, &view, 3);
    assert_eq!(got, vec![("c1".into(), CallMark::Cached), ("c2".into(), CallMark::Sent), ("c3".into(), CallMark::Out)]);
    // nothing repeated (a first request, or one after a change at the start): all paid
    assert_eq!(calls(&history, &cells, &view, 0)[0].1, CallMark::Sent);
    let tokens = call_tokens(&history, &cells);
    assert_eq!(tokens.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), ["c1", "c2", "c3"]);
    assert!(tokens.iter().all(|t| t.1 > 0));
}

/// `calls` as it was when it looked for each cut output in the whole history.
fn legacy_calls(history: &[Message], cells: &[ContextCell], view: &[Message], same: usize) -> Vec<(String, CallMark)> {
    let same = same.min(view.len());
    let results = |m: &Message, id: &str| -> Vec<Part> {
        let of = |p: &&Part| matches!(p, Part::ToolResult { call_id, .. } if call_id == id);
        m.content.iter().filter(of).cloned().collect()
    };
    let mut out = Vec::new();
    for (h, c) in history.iter().zip(cells) {
        for part in &h.content {
            let Part::ToolResult { call_id: id, .. } = part else { continue };
            let mark = match c.state {
                CellState::Whole if view[..same].iter().any(|m| !results(m, id).is_empty()) => CallMark::Cached,
                CellState::Whole => CallMark::Sent,
                CellState::Shrunk => {
                    let alike = |x: &Message| x.role == h.role && key(x) == key(h);
                    let vs: Vec<usize> = (0..view.len()).filter(|&j| alike(&view[j])).collect();
                    let hs = history.iter().filter(|x| alike(x)).count();
                    match (hs, vs.as_slice()) {
                        (1, &[j]) => match (results(h, id).as_slice(), results(&view[j], id).as_slice()) {
                            ([a], [b]) if a == b && j < same => CallMark::Cached,
                            ([a], [b]) if a == b => CallMark::Sent,
                            ([_], [_]) => CallMark::Cut,
                            _ => CallMark::Unknown,
                        },
                        _ => CallMark::Unknown,
                    }
                }
                CellState::Dropped => CallMark::Out,
                CellState::Recalled => CallMark::Back,
                CellState::Unknown => CallMark::Unknown,
            };
            out.push((id.clone(), mark));
        }
    }
    out
}

#[test]
fn cut_outputs_are_marked_as_when_each_one_searched_the_whole_history() {
    let mut s = 11u64;
    let mut next = |n: u64| {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (s >> 33) % n
    };
    let mut seen = std::collections::HashSet::new();
    for _ in 0..400 {
        // few ids, so that some come twice, in one message or in two
        let mut message = |_| {
            let count = next(3) + 1;
            let parts: Vec<Part> = (0..count)
                .map(|_| Part::tool_result(format!("c{}", next(9)), format!("out {}", next(3)), false))
                .collect();
            match next(4) {
                0 => Message::user(format!("ask {}", next(3))),
                _ => Message::tool_results(parts),
            }
        };
        let history: Vec<Message> = (0..8).map(&mut message).collect();
        let view: Vec<Message> = (0..6).map(&mut message).collect();
        let cells: Vec<ContextCell> = history
            .iter()
            .map(|h| {
                let state = match next(4) {
                    0 => CellState::Whole,
                    1 => CellState::Dropped,
                    _ => CellState::Shrunk,
                };
                ContextCell { kind: kind(h), tokens: 1, state, zone: 0 }
            })
            .collect();
        let same = next(8) as usize;
        let got = calls(&history, &cells, &view, same);
        assert_eq!(got, legacy_calls(&history, &cells, &view, same));
        seen.extend(got.into_iter().map(|(_, m)| format!("{m:?}")));
    }
    assert_eq!(seen.len(), 5, "every mark but Back was met: {seen:?}");
}
