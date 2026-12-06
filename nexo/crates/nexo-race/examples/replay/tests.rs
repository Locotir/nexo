use super::*;

fn history(call: Value) -> Vec<Value> {
    let listing = (0..40).map(|i| format!("quillmark_module_{i}.rs")).collect::<Vec<_>>().join("\n");
    vec![
        json!({"role": "user", "content": "list the files"}),
        json!({"role": "assistant", "content": [{"type": "tool_use", "id": "a", "name": "ls", "input": {"p": "."}}]}),
        json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "a", "content": listing}]}),
        call,
    ]
}

fn dropped(h: &[Value]) -> Vec<Value> {
    let mut view = h.to_vec();
    view[2] = json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "a", "content": "[out]"}]});
    view
}

#[test]
fn blind_is_zero_when_a_later_call_drew_on_the_result() {
    let credited = history(json!({"role": "assistant", "content": [
        {"type": "tool_use", "id": "b", "name": "cat", "input": {"path": "quillmark_module_7.rs"}}]}));
    let h = credited;
    assert_eq!(blind(&h, &dropped(&h)), (0, 0));
    let unrelated = history(json!({"role": "assistant", "content": [
        {"type": "tool_use", "id": "b", "name": "cat", "input": {"path": "somewhere_else.rs"}}]}));
    let (missing, open) = blind(&unrelated, &dropped(&unrelated));
    assert!(open > 0 && missing == open, "an unread result left out is blind: {missing} of {open}");
    assert_eq!(blind(&unrelated, &unrelated), (0, open));
}

fn call(id: &str, command: &str, out: &str) -> [Value; 2] {
    [
        json!({"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": "bash", "input": {"command": command}}]}),
        json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": out}]}),
    ]
}

#[test]
fn a_log_folded_into_a_table_with_every_value_kept_counts_nothing_left_out() {
    // the audit log of bench-marathon: a form and one row per line, every shard and checksum still sent
    let sum = |k: u64| format!("{:08x}", k.wrapping_mul(2_654_435_761) & 0xffff_ffff);
    let mut lines: Vec<String> =
        (0..80).map(|k| format!("INFO audit shard {k:03}: flushed, checksum {}", sum(k))).collect();
    lines.extend((0..60).map(|k| format!("INFO audit shard {k:03}: closed")));
    lines.push("WARN inventory/report.py:11 leftover TODO comment".into());
    lines.push("audit failed: 3 problems".into());
    let mut msgs = vec![json!({"role": "user", "content": "Run the audit and fix what it reports."})];
    msgs.extend(call("c1", "python tools/audit.py", &lines.join("\n")));
    let view = Race::new("").unwrap().view(1_000, &msgs, 0.0).unwrap().view;
    assert!(view.iter().any(|m| text_of(m).contains("lines of the form")), "the log is folded into a form");
    // the lines are no longer there as they were: counting line shapes called them left out
    let shown: HashSet<String> = view.iter().flat_map(segments).collect();
    let result = json!({"role": "user", "content": [msgs[2]["content"][0].clone()]});
    assert!(segments(&result).iter().filter(|s| !shown.contains(*s)).count() > 100);
    // every value is there, so none counts
    let (missing, open) = blind(&msgs, &view);
    assert!(open > 100 && missing == 0, "blind {missing} of {open}");
    let (missing, open) = denied_values(&msgs, &view);
    assert!(open > 100 && missing == 0, "denied {missing} of {open}");
}

#[test]
fn a_window_cut_that_drops_lines_still_counts_their_values_left_out() {
    let out: String = (0..2_000).map(|l| format!("data/part_0/row_{l}.csv:{l}: amount_0_{l} = {}\n", l * 7)).collect();
    let mut msgs = vec![json!({"role": "user", "content": "Read the export."})];
    msgs.extend(call("c0", "cat data/part_0", &out));
    let mut cur = Race::new("").unwrap();
    cur.window(8_000);
    let view = cur.view(500, &msgs, 0.0).unwrap().view;
    assert!(view.iter().any(|m| text_of(m).contains("left out here")), "the window cut");
    let (missing, open) = blind(&msgs, &view);
    assert!(missing * 2 > open, "blind: most of the rows are gone: {missing} of {open}");
    let (missing, open) = denied_values(&msgs, &view);
    assert!(missing * 2 > open, "denied: most of the rows are gone: {missing} of {open}");
}

#[test]
fn short_numbers_are_three_digits_and_decimals_standing_alone() {
    let found = short_numbers("paid 250 coins, rate 0.75, v1.2 and abc123 and 1234 and 12");
    let mut found: Vec<_> = found.into_iter().collect();
    found.sort();
    assert_eq!(found, ["0.75", "250"]);
}
